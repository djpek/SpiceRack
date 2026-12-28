//! Follows the active music player through MPRIS and keeps a clock for the song position.
use dbus::arg::{PropMap, RefArg};
use dbus::blocking::{stdintf::org_freedesktop_dbus::Properties, LocalConnection};
use std::time::{Duration, Instant};

const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const TIMEOUT: Duration = Duration::from_millis(250);

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: String,
    pub length: f64,
    /// Beats a minute, when the player knows, otherwise 0.
    pub bpm: f64,
}

/// Song position between reports. Runs on the reported position, or on events alone
/// for players whose Position property never moves.
pub struct Clock {
    at: f64,
    since: Instant,
    pub playing: bool,
    pub trusted: bool,
    last_report: Option<(f64, Instant)>,
}

impl Clock {
    pub fn new(now: Instant) -> Self {
        Clock { at: 0.0, since: now, playing: false, trusted: true, last_report: None }
    }
    pub fn at(&self, now: Instant) -> f64 {
        self.at + if self.playing { now.saturating_duration_since(self.since).as_secs_f64() } else { 0.0 }
    }
    pub fn set(&mut self, at: f64, now: Instant) {
        self.at = at;
        self.since = now;
        self.last_report = None;
    }
    pub fn play(&mut self, playing: bool, now: Instant) {
        if playing != self.playing {
            let at = self.at(now);
            self.set(at, now);
            self.playing = playing;
        }
    }
    /// A Position reading in seconds.
    pub fn report(&mut self, pos: f64, now: Instant) {
        if self.playing {
            match self.last_report {
                Some((old, t)) if now - t >= Duration::from_secs(4) => {
                    self.trusted = (pos - old).abs() > 1.0;
                    self.last_report = Some((pos, now));
                }
                None => self.last_report = Some((pos, now)),
                _ => {}
            }
        }
        if self.trusted {
            self.at = pos;
            self.since = now;
        }
    }
}

pub struct Player {
    /// Bus name without the MPRIS prefix, e.g. "spotify".
    pub name: String,
    pub pid: u32,
    /// Its address on the bus, which signals carry instead of the name.
    pub owner: String,
    pub song: Song,
    pub clock: Clock,
    /// Other apps showing the same song, such as one that only remote-controls this player.
    pub remotes: Vec<String>,
}

fn text(m: &PropMap, k: &str) -> String {
    let Some(v) = m.get(k) else { return String::new() };
    if let Some(s) = v.0.as_str() {
        return s.to_string();
    }
    // a list of names, inside its variant
    let mut out = vec![];
    fn walk(v: &dyn RefArg, out: &mut Vec<String>) {
        if let Some(s) = v.as_str() {
            out.push(s.to_string());
        } else if let Some(it) = v.as_iter() {
            it.for_each(|x| walk(x, out));
        }
    }
    walk(&v.0, &mut out);
    out.join(", ")
}

fn number(v: &dyn RefArg) -> f64 {
    v.as_i64().map(|x| x as f64).or_else(|| v.as_u64().map(|x| x as f64)).or_else(|| v.as_f64()).unwrap_or(0.0)
}

fn song(props: &PropMap) -> Song {
    let Some(meta) = props.get("Metadata") else { return Song::default() };
    let mut m = PropMap::new();
    // the dictionary arrives as key, value, key, value
    if let Some(mut it) = meta.0.as_iter() {
        while let (Some(k), Some(v)) = (it.next(), it.next()) {
            if let Some(k) = k.as_str() {
                m.insert(k.to_string(), dbus::arg::Variant(v.box_clone()));
            }
        }
    }
    Song {
        id: text(&m, "mpris:trackid"),
        title: text(&m, "xesam:title"),
        artist: text(&m, "xesam:artist"),
        album: text(&m, "xesam:album"),
        cover: text(&m, "mpris:artUrl"),
        length: m.get("mpris:length").map_or(0.0, |v| number(&v.0) / 1e6),
        bpm: m.get("xesam:audioBPM").map_or(0.0, |v| number(&v.0)).clamp(0.0, 400.0),
    }
}

/// Browsers also show up as players, for any video in a tab.
fn is_browser(name: &str) -> bool {
    ["firefox", "chrom", "brave", "edge", "opera", "vivaldi", "plasma-browser"].iter().any(|b| name.contains(b))
}

/// Which player to follow: playing before paused, then one that knows its position, as an app that only
/// remote-controls another reports 0, then the one already followed.
fn rank(props: &PropMap, followed: bool) -> (bool, bool, bool) {
    let at = props.get("Position").map_or(0.0, |v| number(&v.0));
    (text(props, "PlaybackStatus") == "Playing", at > 0.0, followed)
}

/// Looks at every player and picks one.
pub fn refresh(bus: &LocalConnection, old: Option<Player>) -> Option<Player> {
    let root = bus.with_proxy("org.freedesktop.DBus", "/org/freedesktop/DBus", TIMEOUT);
    let (names,): (Vec<String>,) = root.method_call("org.freedesktop.DBus", "ListNames", ()).ok()?;
    let mut best: Option<((bool, bool, bool), String, PropMap, Instant)> = None;
    let mut titles: Vec<(String, String)> = vec![];
    for n in names {
        let Some(short) = n.strip_prefix(PREFIX) else { continue };
        if is_browser(short) {
            continue;
        }
        let asked = Instant::now();
        let Ok(p) = bus.with_proxy(n.as_str(), PATH, TIMEOUT).get_all(PLAYER) else { continue };
        let middle = asked + asked.elapsed() / 2;
        let rank = rank(&p, old.as_ref().is_some_and(|o| o.name == short));
        if rank.0 {
            titles.push((short.to_string(), song(&p).title));
        }
        if best.as_ref().map_or(true, |b| rank > b.0) {
            best = Some((rank, short.to_string(), p, middle));
        }
    }
    let ((playing, ..), name, props, when) = best?;
    let song = song(&props);
    let mut pl = match old {
        Some(o) if o.name == name => o,
        _ => {
            let (pid,): (u32,) = root
                .method_call("org.freedesktop.DBus", "GetConnectionUnixProcessID", (format!("{PREFIX}{name}"),))
                .unwrap_or((0,));
            let (owner,): (String,) =
                root.method_call("org.freedesktop.DBus", "GetNameOwner", (format!("{PREFIX}{name}"),)).unwrap_or_default();
            Player { name, pid, owner, song: Song::default(), clock: Clock::new(when), remotes: vec![] }
        }
    };
    if song.id != pl.song.id || song.title != pl.song.title {
        pl.clock.set(0.0, when);
    }
    pl.remotes = titles.into_iter().filter(|(n, t)| playing && *n != pl.name && *t == song.title && !t.is_empty()).map(|(n, _)| n).collect();
    pl.song = song;
    pl.clock.play(playing, when);
    if let Some(v) = props.get("Position") {
        pl.clock.report(number(&v.0) / 1e6, when);
    }
    Some(pl)
}

pub fn position(bus: &LocalConnection, p: &mut Player) {
    let asked = Instant::now();
    let r: Result<Box<dyn RefArg>, _> = bus.with_proxy(format!("{PREFIX}{}", p.name), PATH, TIMEOUT).get(PLAYER, "Position");
    if let Ok(v) = r {
        p.clock.report(number(&v) / 1e6, asked + asked.elapsed() / 2);
    }
}

/// Play, Pause, PlayPause, Next or Previous.
pub fn press(bus: &LocalConnection, p: &Player, button: &str) {
    let _: Result<(), _> = bus.with_proxy(format!("{PREFIX}{}", p.name), PATH, TIMEOUT).method_call(PLAYER, button.to_string(), ());
}

pub fn seek(bus: &LocalConnection, p: &Player, to: f64) {
    let id = if p.song.id.starts_with('/') { p.song.id.clone() } else { format!("/{}", p.song.id.replace(':', "/")) };
    if let Ok(id) = dbus::Path::new(id) {
        let _: Result<(), _> = bus
            .with_proxy(format!("{PREFIX}{}", p.name), PATH, TIMEOUT)
            .method_call(PLAYER, "SetPosition", (id, (to.clamp(0.0, p.song.length) * 1e6) as i64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn s(x: f64) -> Duration {
        Duration::from_secs_f64(x)
    }

    #[test]
    fn follows_reports_pauses_and_seeks() {
        let t = Instant::now();
        let mut c = Clock::new(t);
        c.play(true, t);
        c.report(10.0, t);
        assert!((c.at(t + s(3.0)) - 13.0).abs() < 1e-6);
        c.play(false, t + s(3.0));
        assert!((c.at(t + s(9.0)) - 13.0).abs() < 1e-6);
        c.set(100.0, t + s(9.0));
        c.play(true, t + s(10.0));
        assert!((c.at(t + s(11.0)) - 101.0).abs() < 1e-6);
    }

    #[test]
    fn a_remote_control_is_not_the_player() {
        let app = |status: &str, at: i64| {
            let mut p = PropMap::new();
            p.insert("PlaybackStatus".into(), dbus::arg::Variant(Box::new(status.to_string())));
            p.insert("Position".into(), dbus::arg::Variant(Box::new(at)));
            p
        };
        // Rustify steering Spotify says it plays, at 0
        assert!(rank(&app("Playing", 102_807_000), false) > rank(&app("Playing", 0), true));
        assert!(rank(&app("Playing", 0), false) > rank(&app("Paused", 5_000_000), true));
        assert!(rank(&app("Playing", 1), true) > rank(&app("Playing", 1), false));
    }

    #[test]
    fn stops_trusting_a_stuck_position() {
        let t = Instant::now();
        let mut c = Clock::new(t);
        c.play(true, t);
        c.report(0.0, t);
        c.report(0.0, t + s(5.0));
        assert!(!c.trusted);
        c.set(60.0, t + s(6.0)); // a Seeked event
        c.report(0.0, t + s(7.0));
        assert!((c.at(t + s(8.0)) - 62.0).abs() < 1e-6);
    }

    #[test]
    fn a_seek_back_to_the_same_spot_is_not_stuck() {
        let t = Instant::now();
        let mut c = Clock::new(t);
        c.play(true, t);
        c.report(30.0, t);
        c.set(30.0, t + s(5.0));
        c.report(30.1, t + s(5.1));
        assert!(c.trusted);
    }
}
