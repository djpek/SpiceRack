//! SpiceRack: light extensions for any music player.
mod audio;
mod ext;
mod media;
mod mpris;
mod online;
mod secret;
mod tryout;
mod window;

use dbus::blocking::LocalConnection;
use dbus::channel::{MatchingReceiver, Sender};
use dbus::message::MatchRule;
use dbus_crossroads::Crossroads;
use ext::{Ask, Manifest, Script, World};
use serde_json::{json, Map, Value as Json};
use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use window::{Desktop, Kind, Overlay};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::Window;
use x11rb::protocol::Event;

const NAME: &str = "com.djvryt.SpiceRack";
/// How long a place given by the player counts.
const SPOT: Duration = Duration::from_secs(4);
const TICK: Duration = Duration::from_secs(1);
/// Placement settings every extension has, next to its own.
const PLACE: [(&str, f64, f64); 3] = [("_x", -4000.0, 4000.0), ("_y", -4000.0, 4000.0), ("_scale", 0.25, 4.0)];
const ANCHORS: [&str; 9] = ["beside-right", "beside-left", "top-left", "top", "top-right", "center", "bottom-left", "bottom", "bottom-right"];

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn home(var: &str, or: &str) -> PathBuf {
    let base = std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
    base.unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(or)).join("spicerack")
}

/// Pixels between the player and a panel beside it.
const GAP: i32 = 8;

/// A player window that was moved over for a panel.
struct Room {
    window: Window,
    before: window::Px,
    given: window::Px,
    maximized: bool,
}

/// Orders from the settings window and the tray.
enum Order {
    Set(String, String, Json),
    Open,
    Look,
    Quit,
}
#[derive(Default)]
struct Shared {
    state: String,
    asked: Option<Instant>,
    /// Where the player wants its lyrics drawn, in pixels inside its window. No width while it shows none.
    spot: Option<(window::Px, Instant)>,
    /// Whether an extension can take that place.
    takes: bool,
    orders: Vec<Order>,
}

struct Extension {
    id: String,
    dir: PathBuf,
    manifest: Result<Manifest, String>,
    stamp: Option<SystemTime>,
    script: Option<Script>,
    overlay: Option<Overlay>,
    parent: Option<Window>,
    /// Set while it fills a screen: whether that is the main one.
    full: Option<bool>,
    was_full: bool,
    /// The size it is drawn at, 1 for as written.
    scale: f64,
    /// What the script was last told about its size.
    told: (f64, f64, bool, bool),
    room: Option<Room>,
    /// Why it was switched off, if it was.
    error: Option<String>,
    next: Option<Instant>,
    last: Option<Instant>,
    in_sight: bool,
    spent: Duration,
    frames: u32,
    cost: (f64, u32),
}

struct Host {
    bus: LocalConnection,
    desk: Desktop,
    shared: Arc<Mutex<Shared>>,
    config: Json,
    config_dirty: bool,
    player: Option<mpris::Player>,
    window: Option<Window>,
    /// Where the player's window was seen, and since when.
    settled: (window::Px, Instant),
    /// Look at the windows again then.
    relook: Option<Instant>,
    tap: audio::Tap,
    exts: Vec<Extension>,
    quiet: Option<String>,
    lyrics: online::Lookup<online::Lyrics>,
    cover: online::Lookup<online::Cover>,
    translation: online::Lookup<Vec<String>>,
    usage: (Instant, u64, f64),
}

impl Host {
    fn conf(&self, id: &str, part: &str) -> Map<String, Json> {
        self.config["extensions"][id][part].as_object().cloned().unwrap_or_default()
    }
    fn is_on(&self, id: &str) -> bool {
        self.config["extensions"][id]["on"] == true
    }
    /// Permissions the extension wants that have not been agreed to.
    fn missing(&self, e: &Extension) -> Vec<String> {
        let ok = self.config["extensions"][&e.id]["allowed"].as_array().cloned().unwrap_or_default();
        e.manifest.as_ref().map(|m| m.permissions.iter().filter(|p| !ok.contains(&json!(p))).cloned().collect()).unwrap_or_default()
    }
    /// The person's settings over the defaults.
    fn settings(&self, e: &Extension) -> Map<String, Json> {
        let mut out = Map::new();
        if let Ok(m) = &e.manifest {
            out.insert("_anchor".into(), json!(m.window.anchor));
            out.insert("_x".into(), json!(m.window.x));
            out.insert("_y".into(), json!(m.window.y));
            out.insert("_scale".into(), json!(1.0));
            out.insert("_stick".into(), json!(true));
            out.insert("_smooth".into(), json!(false));
            out.extend(m.setting.iter().map(|s| (s.key.clone(), s.default.clone())));
        }
        for (k, v) in self.conf(&e.id, "set") {
            if out.contains_key(&k) {
                out.insert(k, v);
            }
        }
        out
    }

    fn scan(&mut self) {
        let dir = home("XDG_DATA_HOME", ".local/share").join("extensions");
        let mut found: Vec<PathBuf> = std::fs::read_dir(&dir).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.join("extension.toml").exists()).collect()).unwrap_or_default();
        found.sort();
        for gone in self.exts.iter_mut().filter(|e| !found.contains(&e.dir)) {
            stop(&self.desk, gone);
        }
        self.exts.retain(|e| found.contains(&e.dir));
        for dir in found {
            let stamp = ext::changed(&dir);
            match self.exts.iter().position(|e| e.dir == dir) {
                Some(i) if self.exts[i].stamp == stamp => continue,
                Some(i) => {
                    let old = &mut self.exts[i];
                    stop(&self.desk, old);
                    old.stamp = stamp;
                    old.manifest = Manifest::read(&dir);
                    old.error = None;
                    eprintln!("reloaded {}", old.id);
                }
                None => {
                    let id = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let manifest = Manifest::read(&dir);
                    self.exts.push(Extension { id, dir, manifest, stamp, script: None, overlay: None, parent: None, full: None, was_full: false, scale: 1.0, told: (0.0, 0.0, false, false), room: None, error: None, next: None, last: None, in_sight: false, spent: Duration::ZERO, frames: 0, cost: (0.0, 0) });
                }
            }
        }
    }

    /// Starts, stops and places every extension to match the settings and the desktop.
    fn arrange(&mut self) {
        for i in 0..self.exts.len() {
            let e = &self.exts[i];
            let on = self.is_on(&e.id) && e.error.is_none() && self.missing(e).is_empty();
            let Ok(m) = e.manifest.clone() else { continue };
            let set = self.settings(e);
            if !on {
                give_back(&self.desk, &mut self.exts[i]);
                stop(&self.desk, &mut self.exts[i]);
                continue;
            }
            if e.script.is_none() {
                let cache = home("XDG_CACHE_HOME", ".cache");
                let r = Script::load(&e.dir, &m, set.clone(), self.conf(&e.id, "saved"), cache, self.world(Instant::now()));
                let e = &mut self.exts[i];
                match r {
                    Ok(s) => e.script = Some(s),
                    Err(why) => {
                        fail(&self.desk, e, why);
                        continue;
                    }
                }
            }
            if let Err(why) = self.place(i, &m, &set) {
                fail(&self.desk, &mut self.exts[i], why.to_string());
            }
        }
    }

    fn place(&mut self, i: usize, m: &Manifest, set: &Map<String, Json>) -> Res<()> {
        let num = |k: &str| set[k].as_f64().unwrap_or(0.0);
        let stick = set["_stick"] == true;
        // one that fills the screen hides the others like any window would
        let own: Vec<Window> = self.exts.iter().filter(|e| !e.was_full).filter_map(|e| e.overlay.as_ref().map(|o| o.win)).collect();
        let e = &mut self.exts[i];
        let full = e.full;
        let home = if let Some(main) = full {
            Some(self.desk.monitor(self.window.filter(|_| !main).and_then(|w| self.desk.place(w))))
        } else if stick { self.window.and_then(|w| self.desk.place(w)) } else { Some(self.desk.monitor(None)) };
        let Some(home) = home else {
            // nothing to stick to
            if let Some(o) = e.overlay.take() {
                o.close(&self.desk);
            }
            e.in_sight = false;
            return Ok(());
        };
        let anchor = set["_anchor"].as_str().unwrap_or("");
        let spot = self.shared.lock().unwrap().spot.filter(|s| s.1.elapsed() < SPOT && m.window.inside && stick && full.is_none());
        if let Some((at, when)) = spot {
            self.relook = Some(self.relook.unwrap_or(when + SPOT).min(when + SPOT));
            if at.2 < 60 || at.3 < 60 {
                // the player shows no lyrics now
                give_back(&self.desk, e);
                if let Some(o) = &mut e.overlay {
                    o.show(&self.desk, false)?;
                }
                e.in_sight = false;
                return Ok(());
            }
        }
        let inside = spot.map(|s| s.0);
        let beside = self.window.filter(|_| stick && full.is_none() && inside.is_none() && anchor.starts_with("beside"));
        if home != self.settled.0 && beside.is_some() {
            self.settled = (home, Instant::now());
        }
        let calm = self.settled.1.elapsed() >= Duration::from_millis(600);
        if beside.is_none() {
            give_back(&self.desk, e);
        } else if !calm {
            self.relook = Some(self.settled.1 + Duration::from_millis(650));
        }
        let mut scale = num("_scale").clamp(0.25, 4.0);
        if full.is_some() || inside.is_some() {
            scale = 1.0;
        } else if stick && beside.is_none() {
            // shrinks to fit a small player window, but stays readable
            let room = |have: i32, off: f64, want: u32| (have as f64 - off.abs()) / want as f64;
            scale = scale.min(room(home.2, num("_x"), m.window.width)).min(room(home.3, num("_y"), m.window.height)).max(0.25);
        }
        e.scale = scale;
        let bar = beside.map_or(0, |w| self.desk.title_bar(w));
        let wide = (m.window.width as f64 * scale).round() as i32;
        let size = if full.is_some() {
            (home.2, home.3)
        } else if let Some(at) = inside {
            (at.2.min(4000), at.3.min(4000))
        } else if beside.is_some() {
            // as tall as the player, once that has stopped changing
            let now = e.overlay.as_ref().map(|o| o.size).filter(|_| !calm);
            now.unwrap_or((wide, (home.3 + bar).max(100)))
        } else { ((m.window.width as f64 * scale).round() as i32, (m.window.height as f64 * scale).round() as i32) };
        let parent = if stick && full.is_none() { self.window } else { None };
        if e.overlay.as_ref().is_some_and(|o| o.size != size) || e.parent != parent || e.was_full != full.is_some() {
            if let Some(o) = e.overlay.take() {
                o.close(&self.desk);
            }
        }
        if e.overlay.is_none() {
            e.overlay = Some(Overlay::new(&self.desk, &m.name, size, if full.is_some() { Kind::Full } else { parent.map_or(Kind::Free, Kind::On) }, m.window.clicks)?);
            e.parent = parent;
            e.was_full = full.is_some();
            e.next = Some(Instant::now());
        }
        let tell = if full.is_some() || beside.is_some() || inside.is_some() { (size.0 as f64 / scale, size.1 as f64 / scale, full.is_some(), inside.is_some()) } else { (m.window.width as f64, m.window.height as f64, false, false) };
        if let Some(s) = e.script.as_ref().filter(|_| e.told != tell) {
            s.resize(tell.0, tell.1, tell.2, tell.3)?;
            e.told = tell;
            e.next = Some(Instant::now());
        }
        let o = e.overlay.as_mut().unwrap();
        let x = if anchor.ends_with("left") { home.0 } else if anchor.ends_with("right") { home.0 + home.2 - size.0 } else { home.0 + (home.2 - size.0) / 2 };
        let y = if anchor.starts_with("top") { home.1 } else if anchor.starts_with("bottom") { home.1 + home.3 - size.1 } else { home.1 + (home.3 - size.1) / 2 };
        let at = if full.is_some() {
            (home.0, home.1)
        } else if let Some(at) = inside {
            (home.0 + at.0, home.1 + at.1)
        } else if let Some(win) = beside {
            let right = anchor == "beside-right";
            let screen = self.desk.monitor(Some(home));
            let maximized = self.desk.maximized(win);
            if e.room.as_ref().is_some_and(|r| r.window != win || maximized) {
                e.room = None;
            }
            if calm && e.room.is_none() {
                if let Some(given) = window::make_room(home, wide + GAP, right, screen) {
                    if maximized {
                        self.desk.maximize(win, false)?;
                    }
                    self.desk.reshape(win, given)?;
                    e.room = Some(Room { window: win, before: home, given, maximized });
                }
            }
            let x = if right { (home.0 + home.2 + GAP).min(screen.0 + screen.2 - wide) } else { (home.0 - GAP - wide).max(screen.0) };
            (x, home.1 - bar)
        } else { (x + num("_x") as i32, y + num("_y") as i32) };
        o.move_to(&self.desk, at)?;
        let sight = self.desk.sight(parent, o.win, &own, (at.0, at.1, size.0, size.1));
        // a free-standing one stays below other windows by itself and only stops drawing
        o.show(&self.desk, sight || parent.is_none())?;
        if sight && !e.in_sight {
            e.next = Some(Instant::now());
        }
        e.in_sight = sight;
        Ok(())
    }

    fn world(&self, now: Instant) -> World {
        let b = &self.tap.beat;
        let mut w = World { beat: b.count(now), bpm: b.bpm(), sure: b.sure, loudness: b.loudness, quiet: self.quiet.is_some(), ..World::default() };
        if let Some(p) = &self.player {
            w.has_player = true;
            w.song = p.song.clone();
            w.playing = p.clock.playing;
            w.position = p.clock.at(now);
        }
        w.lyrics = self.lyrics.found.clone();
        w.lyrics_state = self.lyrics.state;
        w.cover = self.cover.found.clone();
        w.translation = self.translation.found.clone();
        w.translation_state = self.translation.state;
        w
    }

    /// Whether a running extension on show may use this.
    fn uses(&self, permission: &str) -> bool {
        self.exts.iter().any(|e| e.in_sight && e.script.is_some() && e.manifest.as_ref().is_ok_and(|m| m.permissions.iter().any(|p| p == permission)))
    }

    /// Looks up lyrics and cover for the song when somebody wants them.
    fn look_up(&mut self) {
        if let Some(song) = self.player.as_ref().map(|p| p.song.clone()).filter(|s| !s.title.is_empty()) {
            let cache = home("XDG_CACHE_HOME", ".cache");
            // length can arrive a moment after the title
            if self.uses("lyrics") && song.length > 0.0 {
                let (s, c) = (song.clone(), cache.clone());
                if self.lyrics.want(&format!("{}|{}|{}", song.id, song.title, song.length), move || online::lyrics(&s, &c)) {
                    self.announce("on_lyrics");
                }
            }
            if self.uses("cover") && !song.cover.is_empty() {
                let url = song.cover.clone();
                let cache = cache.clone();
                self.cover.want(&song.cover, move || online::cover(&url, &cache));
            }
            let language = self.exts.iter().filter(|e| e.in_sight).find_map(|e| e.script.as_ref()?.language());
            if let (true, Some(to), Some(l)) = (self.uses("translate"), language, self.lyrics.found.clone()) {
                let lines: Vec<String> = l.lines.iter().map(|l| l.text.clone()).collect();
                if self.translation.want(&format!("{to}|{}|{}", song.id, song.title), move || online::translation(&song, &lines, &to, &cache)) {
                    self.announce("on_translation");
                }
            }
        }
        if self.lyrics.collect() {
            self.announce("on_lyrics");
        }
        if self.translation.collect() {
            self.announce("on_translation");
        }
        if self.cover.collect() {
            self.announce("on_cover");
        }
    }

    /// Tells every script about something and has it draw again.
    fn announce(&mut self, name: &str) {
        let world = self.world(Instant::now());
        for e in &mut self.exts {
            let Some(s) = &e.script else { continue };
            s.set_world(world.clone());
            if let Err(why) = s.event(name, ()) {
                fail(&self.desk, e, why);
                continue;
            }
            e.next = Some(Instant::now());
        }
    }

    fn draw(&mut self) {
        let now = Instant::now();
        if !self.exts.iter().any(|e| e.in_sight && e.next.is_some_and(|t| t <= now)) {
            return;
        }
        let world = self.world(now);
        for i in 0..self.exts.len() {
            let e = &self.exts[i];
            if !e.in_sight || !e.next.is_some_and(|t| t <= now) {
                continue;
            }
            let set = self.settings(e);
            let scale = e.scale;
            let world = World { quiet: world.quiet && set["_smooth"] != true, ..world.clone() };
            let e = &mut self.exts[i];
            let (Some(s), Some(o), Ok(m)) = (&e.script, &mut e.overlay, &e.manifest) else { continue };
            let gap = Duration::from_secs_f64(1.0 / if world.quiet { m.window.fps.min(5.0) } else { m.window.fps });
            if let Some(soon) = e.last.map(|l| l + gap).filter(|t| *t > now + Duration::from_millis(1)) {
                e.next = Some(soon);
                continue;
            }
            let began = ext::cpu_time();
            let playing = world.playing;
            s.set_world(world);
            let r = s.frame().and_then(|(items, next)| {
                o.paint(&self.desk, items, scale, &mut s.pictures()).map_err(|e| e.to_string())?;
                Ok(next)
            });
            e.spent += ext::cpu_time() - began;
            e.frames += 1;
            e.last = Some(now);
            match r {
                // paused music means nothing moves until something happens
                Ok(next) => e.next = next.filter(|_| playing).map(|n| now + Duration::from_secs_f64(n.clamp(0.0, 3600.0)).max(gap)),
                Err(why) => fail(&self.desk, e, why),
            }
        }
    }

    /// Carries out what scripts asked for and stores what they saved. True when a window has to change.
    fn serve(&mut self) -> bool {
        let mut changed = false;
        for i in 0..self.exts.len() {
            let e = &mut self.exts[i];
            let Some(s) = &e.script else { continue };
            let (asks, saved) = (s.asks(), s.saved());
            if s.pictures().waiting() {
                let done = s.pictures().collect();
                match done {
                    Ok(true) => e.next = Some(Instant::now()),
                    Ok(false) => {}
                    Err(why) => {
                        fail(&self.desk, e, why);
                        continue;
                    }
                }
            }
            if let Some(v) = saved {
                let id = e.id.clone();
                self.config["extensions"][id]["saved"] = Json::Object(v);
                self.config_dirty = true;
            }
            for a in asks.into_iter().take(3) {
                match (a, &self.player) {
                    (Ask::Press(b), Some(p)) => mpris::press(&self.bus, p, b),
                    (Ask::Seek(to), Some(p)) => mpris::seek(&self.bus, p, to),
                    (Ask::Full { on, main }, _) => {
                        self.exts[i].full = on.then_some(main);
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        changed
    }

    /// A click or key for a script.
    fn poke(&mut self, i: usize, event: &str, args: impl mlua::IntoLuaMulti) {
        let world = self.world(Instant::now());
        let e = &mut self.exts[i];
        if let Some(s) = &e.script {
            s.set_world(world);
            if let Err(why) = s.event(event, args) {
                return fail(&self.desk, e, why);
            }
            e.next = Some(Instant::now());
        }
    }

    fn set(&mut self, id: &str, key: &str, v: Json) {
        let Some(i) = self.exts.iter().position(|e| e.id == id) else { return };
        let Ok(m) = self.exts[i].manifest.clone() else { return };
        let number = |lo: f64, hi: f64| v.as_f64().filter(|n| n.is_finite()).map(|n| json!(if hi > lo { n.clamp(lo, hi) } else { n }));
        match key {
            // switching on is also the yes to what it asks for, the window shows the list first
            "on" => {
                self.config["extensions"][id]["on"] = json!(v == true);
                if v == true {
                    self.config["extensions"][id]["allowed"] = json!(m.permissions);
                }
                self.exts[i].error = None;
            }
            _ => {
                let clean = if let Some(p) = PLACE.iter().find(|p| p.0 == key) {
                    number(p.1, p.2)
                } else if key == "_anchor" {
                    v.as_str().filter(|a| ANCHORS.contains(a)).map(|a| json!(a))
                } else if key == "_stick" || key == "_smooth" {
                    v.as_bool().map(|b| json!(b))
                } else {
                    m.setting.iter().find(|s| s.key == key).and_then(|s| match s.kind.as_str() {
                        "number" => number(s.min, s.max),
                        "toggle" => v.as_bool().map(|b| json!(b)),
                        "choice" => v.as_str().filter(|o| s.options.iter().any(|x| x == o)).map(|o| json!(o)),
                        _ => v.as_str().filter(|f| f.is_empty() || f.starts_with('/')).map(|f| json!(f)),
                    })
                };
                let Some(clean) = clean else { return };
                self.config["extensions"][id]["set"][key] = clean;
                let set = self.settings(&self.exts[i]);
                let e = &mut self.exts[i];
                if e.error.take().is_some() {
                    stop(&self.desk, e); // a new setting is worth a new try
                } else if let Some(s) = &e.script {
                    s.set_settings(set);
                    if let Err(why) = s.event("on_setting", key) {
                        fail(&self.desk, e, why);
                    }
                    e.next = Some(Instant::now());
                }
            }
        }
        self.config_dirty = true;
        self.arrange();
    }

    fn save(&mut self) {
        if !std::mem::take(&mut self.config_dirty) {
            return;
        }
        let file = home("XDG_CONFIG_HOME", ".config").join("config.json");
        let part = file.with_extension("part");
        let r = std::fs::create_dir_all(file.parent().unwrap())
            .and_then(|_| std::fs::write(&part, serde_json::to_string_pretty(&self.config).unwrap_or_default()))
            .and_then(|_| std::fs::rename(&part, &file));
        if let Err(e) = r {
            eprintln!("could not save the settings: {e}");
        }
    }

    /// Live numbers for the settings window.
    fn report(&mut self, now: Instant) -> String {
        let spent = proc_ticks(std::process::id()) + self.tap.pid().map_or(0, proc_ticks);
        let dt = now.duration_since(self.usage.0).as_secs_f64();
        if dt >= 0.9 {
            self.usage = (now, spent, (spent.saturating_sub(self.usage.1)) as f64 / dt); // 100 ticks a second, so this is percent of a core
        }
        let exts: Vec<Json> = self
            .exts
            .iter()
            .map(|e| {
                let mut v = json!({"id": e.id, "on": self.is_on(&e.id), "error": e.error, "cpu": e.cost.0, "fps": e.cost.1, "in_sight": e.in_sight, "values": self.settings(e), "missing": self.missing(e)});
                match &e.manifest {
                    Ok(m) => {
                        v["name"] = json!(m.name);
                        v["about"] = json!(format!("{} By {}, {}.", m.description, m.author, m.license));
                        v["settings"] = json!(m.setting);
                    }
                    Err(why) => {
                        v["name"] = json!(e.id);
                        v["error"] = json!(why);
                    }
                }
                v
            })
            .collect();
        let player = self.player.as_ref().map(|p| {
            json!({"name": p.name, "remotes": p.remotes, "title": p.song.title, "artist": p.song.artist, "playing": p.clock.playing, "position": p.clock.at(now), "reported": p.clock.trusted})
        });
        let b = &self.tap.beat;
        json!({"player": player, "quiet": self.quiet, "translation": self.translation.state, "lyrics": {"state": self.lyrics.state, "lines": self.lyrics.found.as_ref().map_or(0, |l| l.lines.len()), "word_timed": self.lyrics.found.as_ref().is_some_and(|l| l.lines.iter().any(|l| l.words.len() > 1))}, "cpu": self.usage.2, "memory": resident(std::process::id()) + self.tap.pid().map_or(0.0, resident),
            "beat": {"given": b.given, "bpm": b.bpm(), "sure": b.sure, "count": b.count(now), "loudness": b.loudness}, "extensions": exts})
        .to_string()
    }
}

/// Memory of its own in MB, leaving out libraries shared with other programs.
fn resident(pid: u32) -> f64 {
    let s = std::fs::read_to_string(format!("/proc/{pid}/statm")).unwrap_or_default();
    let n: Vec<f64> = s.split(' ').filter_map(|x| x.parse().ok()).collect();
    if n.len() > 2 { (n[1] - n[2]) * 4096.0 / 1e6 } else { 0.0 }
}

fn proc_ticks(pid: u32) -> u64 {
    let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let f: Vec<&str> = s.rsplit(')').next().unwrap_or("").split_whitespace().collect();
    [11, 12].iter().filter_map(|&i| f.get(i)?.parse::<u64>().ok()).sum()
}

fn stop(d: &Desktop, e: &mut Extension) {
    e.script = None;
    e.told = (0.0, 0.0, false, false);
    e.next = None;
    e.in_sight = false;
    e.cost = (0.0, 0);
    (e.full, e.was_full) = (None, false);
    if let Some(o) = e.overlay.take() {
        o.close(d);
    }
}
/// Puts the player's window back the way it was, unless somebody has changed it since.
fn give_back(d: &Desktop, e: &mut Extension) {
    let Some(r) = e.room.take() else { return };
    let close = |a: i32, b: i32| (a - b).abs() <= 4;
    if d.place(r.window).is_some_and(|p| close(p.0, r.given.0) && close(p.2, r.given.2)) {
        let _ = d.reshape(r.window, r.before);
        if r.maximized {
            let _ = d.maximize(r.window, true);
        }
    }
}
fn fail(d: &Desktop, e: &mut Extension, why: String) {
    eprintln!("{} was switched off: {why}", e.id);
    stop(d, e);
    e.error = Some(why);
}

/// Blender or a game, by the names of running programs.
fn heavy_program() -> Option<String> {
    for p in std::fs::read_dir("/proc").ok()?.flatten() {
        if !p.file_name().to_string_lossy().starts_with(|c: char| c.is_ascii_digit()) {
            continue;
        }
        let name = std::fs::read_to_string(p.path().join("comm")).unwrap_or_default();
        let name = name.trim();
        if name == "blender" {
            return Some("Blender".into());
        }
        // Steam starts every game under this helper
        if name == "reaper" && std::fs::read(p.path().join("cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains("SteamLaunch")) {
            return Some("a game".into());
        }
        if name.starts_with("gamescope") || name.starts_with("BeamNG") {
            return Some("a game".into());
        }
    }
    None
}

fn open_window() {
    let exe = std::env::current_exe().map(|p| p.with_file_name("spicerack-window")).unwrap_or_else(|_| "spicerack-window".into());
    match std::process::Command::new(exe).spawn() {
        Ok(mut c) => {
            std::thread::spawn(move || c.wait());
        }
        Err(e) => eprintln!("could not open the settings window: {e}"),
    }
}

/// `spicerack translate [LANGUAGE]`: for other programs, such as a player with its own lyrics. Takes
/// {"title", "artist", "lines"} as JSON, gives a JSON list with a text for each line.
fn translate(language: Option<&String>) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Ask {
        title: String,
        artist: String,
        lines: Vec<String>,
    }
    let mut s = String::new();
    std::io::Read::read_to_string(&mut std::io::Read::take(std::io::stdin(), 1 << 20), &mut s).map_err(|e| e.to_string())?;
    let ask: Ask = serde_json::from_str(&s).map_err(|e| e.to_string())?;
    // without a language, the one picked for SpiceRack's own lyrics
    let conf = std::fs::read_to_string(home("XDG_CONFIG_HOME", ".config").join("config.json")).unwrap_or_default();
    let conf: Json = serde_json::from_str(&conf).unwrap_or_default();
    let set = conf["extensions"]["lyrics"]["set"]["translate"].as_str().filter(|l| *l != "off");
    let to = language.map(|l| l.as_str()).or(set).unwrap_or("English");
    let song = mpris::Song { title: ask.title, artist: ask.artist, ..Default::default() };
    let out = online::translation(&song, &ask.lines, to, &home("XDG_CACHE_HOME", ".cache"));
    match out {
        Ok(l) => Ok(json!(l.unwrap_or_else(|| vec![String::new(); ask.lines.len()])).to_string()),
        Err(e) if e == online::NO_KEY => Err("Add your Gemini key in the SpiceRack window".into()),
        Err(e) if e.contains("429") => Err("Gemini's free limit is used up for now".into()),
        Err(e) if e.contains("error: 40") => Err("Gemini did not accept the key".into()),
        Err(_) => Err("Gemini can't be reached".into()),
    }
}

/// The settings service and the tray icon, both on the message bus.
fn publish(bus: &LocalConnection, shared: &Arc<Mutex<Shared>>) -> Res<()> {
    let mut cr = Crossroads::new();
    let order = |s: &Arc<Mutex<Shared>>, o: Order| s.lock().unwrap().orders.push(o);
    let s = shared.clone();
    let control = cr.register(NAME, move |b| {
        let a = s.clone();
        b.method("State", (), ("json",), move |_, _: &mut (), (): ()| {
            let mut s = a.lock().unwrap();
            s.asked = Some(Instant::now());
            Ok((s.state.clone(),))
        });
        let a = s.clone();
        b.method("Set", ("extension", "key", "json"), (), move |_, _: &mut (), (e, k, v): (String, String, String)| {
            let v = serde_json::from_str(&v).map_err(|e| dbus::MethodErr::invalid_arg(&e.to_string()))?;
            order(&a, Order::Set(e, k, v));
            Ok(())
        });
        // a player with its own lyrics area calls this every second. True means it can leave the area empty
        let a = s.clone();
        b.method("Place", ("x", "y", "width", "height"), ("taken",), move |_, _: &mut (), at: (i32, i32, i32, i32)| {
            let mut s = a.lock().unwrap();
            let news = s.spot.map_or(true, |o| o.0 != at || o.1.elapsed() > SPOT);
            s.spot = Some((at, Instant::now()));
            if news {
                s.orders.push(Order::Look);
            }
            Ok((s.takes,))
        });
        let a = s.clone();
        b.method("Open", (), (), move |_, _: &mut (), (): ()| Ok(order(&a, Order::Open)));
        let a = s.clone();
        b.method("Quit", (), (), move |_, _: &mut (), (): ()| Ok(order(&a, Order::Quit)));
    });
    cr.insert("/", &[control], ());

    let icon = image::load_from_memory(include_bytes!("../assets/icon.png"))?.to_rgba8();
    let argb: Vec<u8> = icon.pixels().flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
    let pixmap = vec![(icon.width() as i32, icon.height() as i32, argb)];
    let s = shared.clone();
    let tray = cr.register("org.kde.StatusNotifierItem", move |b| {
        for (k, v) in [("Category", "ApplicationStatus"), ("Id", "spicerack"), ("Title", "SpiceRack"), ("Status", "Active"), ("IconName", "")] {
            b.property::<String, _>(k).get(move |_, _| Ok(v.to_string()));
        }
        b.property::<Vec<(i32, i32, Vec<u8>)>, _>("IconPixmap").get(move |_, _| Ok(pixmap.clone()));
        b.property::<bool, _>("ItemIsMenu").get(|_, _| Ok(false));
        for m in ["Activate", "SecondaryActivate", "ContextMenu"] {
            let a = s.clone();
            b.method(m, ("x", "y"), (), move |_, _: &mut (), _: (i32, i32)| Ok(order(&a, Order::Open)));
        }
    });
    cr.insert("/StatusNotifierItem", &[tray], ());
    bus.start_receive(MatchRule::new_method_call(), Box::new(move |m, c| {
        let _ = cr.handle_message(m, c);
        true
    }));
    Ok(())
}

fn join_tray(bus: &LocalConnection) {
    let me = bus.unique_name().to_string();
    let m = dbus::Message::call_with_args("org.kde.StatusNotifierWatcher", "/StatusNotifierWatcher", "org.kde.StatusNotifierWatcher", "RegisterStatusNotifierItem", (me,));
    let _ = bus.send(m);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "translate") {
        match translate(args.get(1)) {
            Ok(l) => return println!("{l}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    if args.first().is_some_and(|a| a == "try") {
        ext::load_fonts(&home("XDG_CACHE_HOME", ".cache"));
        match tryout::run(&args[1..]) {
            Ok(()) => return,
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    if let Err(e) = run() {
        eprintln!("SpiceRack stopped: {e}");
        std::process::exit(1);
    }
}

fn run() -> Res<()> {
    let mut line = dbus::channel::Channel::get_private(dbus::channel::BusType::Session)?;
    line.set_watch_enabled(true); // so the main loop can sleep on it
    let bus = LocalConnection::from(line);
    let first = bus.request_name(NAME, false, false, true)?;
    if first != dbus::blocking::stdintf::org_freedesktop_dbus::RequestNameReply::PrimaryOwner {
        // already running: show its window
        let _: Result<(), _> = bus.with_proxy(NAME, "/", TICK).method_call(NAME, "Open", ());
        return Ok(());
    }
    let shared = Arc::new(Mutex::new(Shared::default()));
    publish(&bus, &shared)?;
    join_tray(&bus);

    // what the players say, kept for the main loop
    #[derive(Default)]
    struct News {
        changed: bool,
        seeks: Vec<(String, f64, Instant)>,
        tray: bool,
    }
    let news = Rc::new(RefCell::new(News::default()));
    for (iface, member) in [("org.freedesktop.DBus.Properties", "PropertiesChanged"), ("org.mpris.MediaPlayer2.Player", "Seeked"), ("org.freedesktop.DBus", "NameOwnerChanged")] {
        let mut r = MatchRule::new_signal(iface, member);
        if member != "NameOwnerChanged" {
            r = r.with_path("/org/mpris/MediaPlayer2");
        }
        bus.add_match_no_cb(&r.match_str())?;
        let n = news.clone();
        bus.start_receive(r, Box::new(move |m, _| {
            let mut n = n.borrow_mut();
            match member {
                "Seeked" => {
                    if let (Some(at), Some(who)) = (m.get1::<i64>(), m.sender()) {
                        n.seeks.push((who.to_string(), at as f64 / 1e6, Instant::now()));
                    }
                }
                "NameOwnerChanged" => {
                    let name: String = m.get1().unwrap_or_default();
                    n.changed |= name.starts_with("org.mpris.");
                    n.tray |= name == "org.kde.StatusNotifierWatcher";
                }
                _ => n.changed = true,
            }
            true
        }));
    }

    let config = match std::fs::read_to_string(home("XDG_CONFIG_HOME", ".config").join("config.json")) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| format!("the settings file is damaged: {e}"))?,
        Err(_) => json!({}),
    };
    ext::load_fonts(&home("XDG_CACHE_HOME", ".cache"));
    let now = Instant::now();
    let mut h = Host { player: mpris::refresh(&bus, None), bus, desk: Desktop::open()?, shared, config, config_dirty: false, window: None, settled: ((0, 0, 0, 0), now), relook: None, tap: audio::Tap::new(), exts: vec![], quiet: heavy_program(), lyrics: online::Lookup::new(), cover: online::Lookup::new(), translation: online::Lookup::new(), usage: (now, 0, 0.0) };
    let (mut tick, mut slow, mut recheck) = (now, now, None::<Instant>);
    let mut look = true;

    loop {
        // 1. the message bus
        while h.bus.process(Duration::ZERO)? {}
        let n = std::mem::take(&mut *news.borrow_mut());
        if n.tray {
            join_tray(&h.bus);
        }
        if n.changed || !n.seeks.is_empty() {
            let before = h.player.as_ref().map(|p| (p.song.clone(), p.clock.playing, p.name.clone()));
            let remotes = h.player.as_ref().map(|p| p.remotes.clone());
            h.player = mpris::refresh(&h.bus, h.player.take());
            if let Some(p) = &mut h.player {
                for (who, at, when) in &n.seeks {
                    if *who == p.owner {
                        p.clock.set(*at, *when);
                    }
                }
            }
            let after = h.player.as_ref().map(|p| (p.song.clone(), p.clock.playing, p.name.clone()));
            if before.as_ref().map(|b| &b.2) != after.as_ref().map(|a| &a.2) || remotes != h.player.as_ref().map(|p| p.remotes.clone()) {
                look = true;
            }
            if before.as_ref().map(|b| &b.0) != after.as_ref().map(|a| &a.0) {
                h.announce("on_song");
            }
            if before.map(|b| b.1) != after.map(|a| a.1) {
                h.announce("on_play");
                tick = Instant::now();
            }
            if !n.seeks.is_empty() {
                h.announce("on_seek");
            }
            // players can report the old song's position for a moment
            recheck = Some(Instant::now() + Duration::from_millis(400));
        }
        let orders = std::mem::take(&mut h.shared.lock().unwrap().orders);
        for o in orders {
            match o {
                Order::Set(e, k, v) => h.set(&e, &k, v),
                Order::Open => open_window(),
                Order::Look => look = true,
                Order::Quit => {
                    h.exts.iter_mut().for_each(|e| give_back(&h.desk, e));
                    h.desk.conn.flush()?;
                    h.save();
                    return Ok(());
                }
            }
            tick = Instant::now();
        }

        // 2. the desktop
        while let Some(ev) = h.desk.conn.poll_for_event()? {
            match ev {
                Event::Expose(e) => {
                    if let Some(o) = h.exts.iter().filter_map(|x| x.overlay.as_ref()).find(|o| o.win == e.window) {
                        o.expose(&h.desk)?;
                    }
                }
                Event::ButtonPress(b) if b.detail == 1 => {
                    let Some(i) = h.exts.iter().position(|x| x.overlay.as_ref().is_some_and(|o| o.win == b.event)) else { continue };
                    let scale = h.exts[i].scale;
                    h.poke(i, "on_click", (b.event_x as f64 / scale, b.event_y as f64 / scale));
                }
                Event::KeyPress(k) => {
                    let Some(i) = h.exts.iter().position(|x| x.was_full && x.overlay.as_ref().is_some_and(|o| o.win == k.event)) else { continue };
                    match h.desk.key(k.detail) {
                        // always gets out, whatever the script does
                        Some("escape") => {
                            h.exts[i].full = None;
                            look = true;
                        }
                        Some(name) => h.poke(i, "on_key", name),
                        None => {}
                    }
                }
                Event::ClientMessage(m) if h.desk.wants_close(&m) => {
                    if let Some(e) = h.exts.iter_mut().find(|x| x.overlay.as_ref().is_some_and(|o| o.win == m.window)) {
                        e.full = None;
                        look = true;
                    }
                }
                Event::ConfigureNotify(c) if Some(c.window) == h.window => look = true,
                Event::DestroyNotify(d) if Some(d.window) == h.window => {
                    h.window = None;
                    look = true;
                }
                Event::PropertyNotify(p) => {
                    let a = &h.desk.atoms;
                    look |= [a._NET_CLIENT_LIST_STACKING, a._NET_CURRENT_DESKTOP, a._NET_WM_STATE].contains(&p.atom);
                }
                Event::Error(e) => eprintln!("the desktop refused something: {e:?}"),
                _ => {}
            }
        }

        // 3. sound
        while let Some(fd) = h.tap.fd() {
            let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            if unsafe { libc::poll(&mut p, 1, 0) } < 1 || !h.tap.read() {
                break;
            }
        }

        // 4. the clock
        let now = Instant::now();
        if recheck.is_some_and(|t| t <= now) {
            recheck = None;
            if let Some(p) = &mut h.player {
                mpris::position(&h.bus, p);
            }
        }
        if now >= tick {
            tick = now + TICK;
            h.scan();
            if now >= slow {
                slow = now + 5 * TICK;
                let q = heavy_program();
                if q != h.quiet {
                    eprintln!("quiet mode: {}", q.as_deref().unwrap_or("off"));
                    h.quiet = q;
                    h.announce("on_quiet");
                }
                if let Some(p) = h.player.as_mut().filter(|p| p.clock.playing) {
                    mpris::position(&h.bus, p);
                }
            }
            for e in &mut h.exts {
                e.cost = (e.spent.as_secs_f64() * 100.0, e.frames);
                (e.spent, e.frames) = (Duration::ZERO, 0);
            }
            if h.window.is_none() && h.player.is_some() {
                look = true;
            }
            h.save();
            if h.shared.lock().unwrap().asked.is_some_and(|t| t.elapsed() < 5 * TICK) || h.shared.lock().unwrap().state.is_empty() {
                let s = h.report(now);
                h.shared.lock().unwrap().state = s;
            }
            if h.exts.iter().any(|e| e.script.is_none() && e.error.is_none() && h.is_on(&e.id)) {
                look = true;
            }
        }
        if h.relook.is_some_and(|t| t <= now) {
            h.relook = None;
            look = true;
        }
        if look {
            look = false;
            // the app somebody steers the music with is the one they look at
            h.window = h.player.as_ref().and_then(|p| {
                let remote = p.remotes.iter().filter_map(|r| h.desk.player_window(r, 0)).find(|&w| !h.desk.hidden(w));
                remote.or_else(|| h.desk.player_window(&p.name, p.pid))
            });
            h.arrange();
        }
        h.look_up();
        h.shared.lock().unwrap().takes = h.exts.iter().any(|e| e.script.is_some() && e.manifest.as_ref().is_ok_and(|m| m.window.inside));
        let wants_sound = h.uses("sound");
        let who = h.player.as_ref().filter(|p| wants_sound && p.clock.playing).map(|p| (p.name.clone(), p.pid));
        h.tap.beat.given = h.player.as_ref().map_or(0.0, |p| p.song.bpm);
        h.tap.tend(who.as_ref().map(|(n, p)| (n.as_str(), *p)));

        // 5. drawing
        h.draw();
        look |= h.serve();
        h.desk.conn.flush()?;

        // 6. sleep until something happens
        let busy = h.tap.connecting() || h.lyrics.waiting() || h.cover.waiting() || h.translation.waiting() || h.exts.iter().any(|e| e.script.as_ref().is_some_and(|s| s.pictures().waiting()));
        let mut until = if look {
            now
        } else if busy { tick.min(now + Duration::from_millis(100)) } else { tick };
        until = h.exts.iter().filter(|e| e.in_sight).filter_map(|e| e.next).chain(recheck).chain(h.relook).fold(until, Instant::min);
        let ms = until.saturating_duration_since(Instant::now()).as_micros().div_ceil(1000) as i32;
        let fd = |fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let mut fds = vec![fd(h.bus.channel().watch().fd), fd(h.desk.conn.stream().as_raw_fd())];
        fds.extend(h.tap.fd().map(fd));
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
    }
}
