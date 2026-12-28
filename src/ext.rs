//! Extensions: the manifest, the sandboxed Luau script and the list of things it draws.
use crate::media::Pictures;
use mlua::{Function, Lua, Table, Value, VmState};
use serde::Deserialize;
use serde_json::{json, Map, Value as Json};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

/// Processor time one call into a script may take.
const FRAME_LIMIT: Duration = Duration::from_millis(10);
/// Time not used is saved up to this much, for the rare call that loads fonts or a new song.
const SAVED_LIMIT: Duration = Duration::from_millis(100);
const START_LIMIT: Duration = Duration::from_millis(300);
const MEMORY_LIMIT: usize = 16 << 20;
const MAX_ITEMS: usize = 1000;
const MAX_TEXT: usize = 4000;
pub const PERMISSIONS: [&str; 4] = ["sound", "lyrics", "cover", "translate"];

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub name: String,
    pub author: String,
    pub license: String,
    #[serde(default)]
    pub description: String,
    pub api: u32,
    #[serde(default)]
    pub permissions: Vec<String>,
    pub window: WindowSpec,
    #[serde(default)]
    pub setting: Vec<Setting>,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct WindowSpec {
    pub width: u32,
    pub height: u32,
    #[serde(default = "thirty")]
    pub fps: f64,
    #[serde(default)]
    pub clicks: bool,
    /// May fill the screen when its script asks.
    #[serde(default)]
    pub full: bool,
    /// Takes the place of the lyrics in a player that offers it.
    #[serde(default)]
    pub inside: bool,
    #[serde(default = "corner")]
    pub anchor: String,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
}
fn thirty() -> f64 {
    30.0
}
fn corner() -> String {
    "bottom-right".into()
}

#[derive(Deserialize, serde::Serialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub key: String,
    pub label: String,
    /// number, toggle, choice or file
    pub kind: String,
    pub default: Json,
    #[serde(default)]
    pub min: f64,
    #[serde(default)]
    pub max: f64,
    #[serde(default)]
    pub step: f64,
    #[serde(default)]
    pub options: Vec<String>,
}

impl Manifest {
    pub fn read(dir: &Path) -> Result<Manifest, String> {
        let s = std::fs::read_to_string(dir.join("extension.toml")).map_err(|e| format!("extension.toml: {e}"))?;
        let mut m: Manifest = toml::from_str(&s).map_err(|e| format!("extension.toml: {e}"))?;
        if m.api != 1 {
            return Err(format!("needs function set {}, this SpiceRack has 1", m.api));
        }
        if let Some(p) = m.permissions.iter().find(|p| !PERMISSIONS.contains(&p.as_str())) {
            return Err(format!("asks for something unknown: {p}"));
        }
        if !(16..=2000).contains(&m.window.width) || !(16..=2000).contains(&m.window.height) {
            return Err("the window must be 16 to 2000 wide and high".into());
        }
        if let Some(s) = m.setting.iter().find(|s| !["number", "toggle", "choice", "file"].contains(&s.kind.as_str()) || s.key.starts_with('_')) {
            return Err(format!("setting {} has an unknown kind or a name starting with _", s.key));
        }
        m.window.fps = m.window.fps.clamp(1.0, 30.0);
        Ok(m)
    }
}

pub fn changed(dir: &Path) -> Option<SystemTime> {
    let t = |f: &str| std::fs::metadata(dir.join(f)).and_then(|m| m.modified()).ok();
    t("extension.toml").max(t("main.luau"))
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
impl Rect {
    pub fn union(self, o: Rect) -> Rect {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect { x, y, w: (self.x + self.w).max(o.x + o.w) - x, h: (self.y + self.h).max(o.y + o.h) - y }
    }
    pub fn touches(self, o: Rect) -> bool {
        self.x < o.x + o.w && o.x < self.x + self.w && self.y < o.y + o.h && o.y < self.y + self.h
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum What {
    Box { radius: f64 },
    /// `fill` is how much of it, from the left, has the second color.
    /// `soft` is how gradual its edge is. `blur` and `glow` are in pixels and 0 to 1, `zoom` grows from the left.
    Text { text: String, size: f64, bold: bool, align: u8, fill: f64, fill_color: [f64; 4], soft: f64, blur: f64, glow: f64, zoom: f64 },
    /// `shade` darkens it, from 0 to 1.
    Picture { id: usize, frame: usize, version: u32, radius: f64, shade: f64 },
    Icon(&'static str),
}
const ICONS: [&str; 6] = ["play", "pause", "next", "previous", "expand", "close"];
#[derive(Clone, PartialEq, Debug)]
pub struct Item {
    pub at: Rect,
    pub color: [f64; 4],
    pub what: What,
}

impl Item {
    /// Everything it touches, with what glows or grows past its place.
    pub fn area(&self) -> Rect {
        let Rect { x, y, w, h } = self.at;
        let What::Text { size, blur, glow, zoom, .. } = &self.what else { return self.at };
        let out = (blur * 2.0).max(if *glow > 0.0 { size * 0.8 } else { 0.0 }) + h * (zoom - 1.0).max(0.0);
        Rect { x: x - out, y: y - out, w: w * zoom.max(1.0) + 2.0 * out, h: h + 2.0 * out }
    }
}

/// The areas that differ between two drawings.
pub fn damage(old: &[Item], new: &[Item]) -> Vec<Rect> {
    let mut out: Vec<Rect> = vec![];
    for i in 0..old.len().max(new.len()) {
        let (a, b) = (old.get(i), new.get(i));
        if a == b {
            continue;
        }
        for r in [a, b].into_iter().flatten().map(|x| x.area()) {
            match out.iter().position(|o| o.touches(r)) {
                Some(k) => out[k] = out[k].union(r),
                None => out.push(r),
            }
        }
    }
    if out.len() > 8 {
        return vec![out.into_iter().reduce(Rect::union).unwrap()];
    }
    out
}

/// What a script can see of the world, refreshed before each call.
#[derive(Default, Clone)]
pub struct World {
    pub song: crate::mpris::Song,
    pub has_player: bool,
    pub playing: bool,
    pub position: f64,
    pub beat: f64,
    pub bpm: f64,
    pub sure: f64,
    pub loudness: f64,
    pub quiet: bool,
    pub lyrics: Option<Rc<crate::online::Lyrics>>,
    pub lyrics_state: &'static str,
    pub cover: Option<Rc<crate::online::Cover>>,
    pub translation: Option<Rc<Vec<String>>>,
    pub translation_state: &'static str,
}

struct Inner {
    world: RefCell<World>,
    items: RefCell<Vec<Item>>,
    settings: RefCell<Map<String, Json>>,
    saved: RefCell<Map<String, Json>>,
    saved_dirty: Cell<bool>,
    asks: RefCell<Vec<Ask>>,
    pictures: RefCell<Pictures>,
    deadline: Cell<Duration>,
    spare: Cell<Duration>,
    /// Width, height, whether that is a whole screen, and whether it is a place inside the player.
    size: Cell<(f64, f64, bool, bool)>,
    /// The cover already handed to the pictures, by address, with its places.
    cover: Cell<(usize, usize, usize)>,
    ruler: pango::Layout,
    /// The language the script wants the lyrics in.
    language: RefCell<Option<String>>,
}

/// Things a script asks the host to do.
#[derive(Debug)]
pub enum Ask {
    Press(&'static str),
    Seek(f64),
    /// Fill a screen: the main one, or the one the player is on.
    Full { on: bool, main: bool },
}

pub struct Script {
    lua: Lua,
    inner: Rc<Inner>,
}

#[link(name = "fontconfig")]
extern "C" {
    fn FcConfigAppFontAddFile(config: *mut libc::c_void, file: *const libc::c_char) -> libc::c_int;
}

/// Makes Lato known to this program only, nothing gets installed. It has to be a file for that.
pub fn load_fonts(cache: &Path) {
    for (name, data) in [("Lato-Regular.ttf", &include_bytes!("../assets/fonts/Lato-Regular.ttf")[..]), ("Lato-Bold.ttf", &include_bytes!("../assets/fonts/Lato-Bold.ttf")[..])] {
        let file = cache.join(name);
        if std::fs::metadata(&file).map_or(true, |m| m.len() != data.len() as u64) {
            let _ = std::fs::create_dir_all(cache).and_then(|_| std::fs::write(&file, data));
        }
        if let Ok(path) = std::ffi::CString::new(file.as_os_str().as_encoded_bytes()) {
            unsafe { FcConfigAppFontAddFile(std::ptr::null_mut(), path.as_ptr()) };
        }
    }
}

pub fn font(size: f64, bold: bool) -> pango::FontDescription {
    // letters Lato lacks come from the next ones
    let mut f = pango::FontDescription::new();
    f.set_family("Lato, Noto Sans, Noto Sans CJK JP, Sans");
    f.set_weight(if bold { pango::Weight::Bold } else { pango::Weight::Normal });
    f.set_absolute_size(size * pango::SCALE as f64);
    f
}

pub fn cpu_time() -> Duration {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

fn color(v: Option<String>) -> mlua::Result<[f64; 4]> {
    let s = v.unwrap_or_else(|| "#ffffff".into());
    let h = s.trim_start_matches('#');
    let n = u32::from_str_radix(h, 16).ok().filter(|_| h.len() == 6 || h.len() == 8);
    let n = n.ok_or_else(|| mlua::Error::runtime(format!("{s} is not a color, write #rrggbb or #rrggbbaa")))?;
    let n = if h.len() == 6 { n << 8 | 255 } else { n };
    Ok([24, 16, 8, 0].map(|k| (n >> k & 255) as f64 / 255.0))
}

fn to_lua(lua: &Lua, v: &Json) -> mlua::Result<Value> {
    Ok(match v {
        Json::Bool(b) => Value::Boolean(*b),
        Json::Number(n) => Value::Number(n.as_f64().unwrap_or(0.0)),
        Json::String(s) => Value::String(lua.create_string(s)?),
        _ => Value::Nil,
    })
}

impl Script {
    pub fn load(dir: &Path, m: &Manifest, settings: Map<String, Json>, saved: Map<String, Json>, cache: PathBuf, world: World) -> Result<Script, String> {
        let code = std::fs::read_to_string(dir.join("main.luau")).map_err(|e| format!("main.luau: {e}"))?;
        let inner = Rc::new(Inner {
            world: RefCell::new(world), // known from the first line on, no event repeats what already happened
            items: Default::default(),
            settings: RefCell::new(settings),
            saved: RefCell::new(saved),
            saved_dirty: Cell::new(false),
            asks: Default::default(),
            pictures: RefCell::new(Pictures::new(dir.to_path_buf(), cache)),
            deadline: Cell::new(Duration::ZERO),
            spare: Cell::new(SAVED_LIMIT),
            size: Default::default(),
            cover: Default::default(),
            language: Default::default(),
            ruler: pango::Layout::new(&pangocairo::prelude::FontMapExt::create_context(&pangocairo::FontMap::default())),
        });
        let s = Script { lua: Lua::new(), inner };
        s.setup(m, &code).map_err(|e| e.to_string())?;
        Ok(s)
    }

    fn setup(&self, m: &Manifest, code: &str) -> mlua::Result<()> {
        let lua = &self.lua;
        lua.set_memory_limit(MEMORY_LIMIT)?;
        let sr = lua.create_table()?;
        let i = &self.inner;
        macro_rules! add {
            ($name:literal, |$lua:ident, $w:ident, $a:tt : $t:ty| $body:expr) => {{
                let $w = i.clone();
                sr.set($name, lua.create_function(move |$lua, $a: $t| $body)?)?;
            }};
        }
        // a function, because Luau reads plain values of sr only once, at the start
        i.size.set((m.window.width as f64, m.window.height as f64, false, false));
        add!("size", |_l, w, (): ()| Ok(w.size.get()));

        add!("song", |lua, w, (): ()| {
            let w = w.world.borrow();
            if !w.has_player {
                return Ok(None);
            }
            let t = lua.create_table()?;
            t.set("id", w.song.id.as_str())?;
            t.set("title", w.song.title.as_str())?;
            t.set("artist", w.song.artist.as_str())?;
            t.set("album", w.song.album.as_str())?;
            t.set("length", w.song.length)?;
            Ok(Some(t))
        });
        add!("playing", |_l, w, (): ()| Ok(w.world.borrow().playing));
        add!("position", |_l, w, (): ()| Ok(w.world.borrow().position));
        add!("quiet", |_l, w, (): ()| Ok(w.world.borrow().quiet));
        let sound = m.permissions.iter().any(|p| p == "sound");
        add!("beat", |lua, w, (): ()| {
            if !sound {
                return Err(mlua::Error::runtime("sr.beat needs permissions = [\"sound\"]"));
            }
            let w = w.world.borrow();
            let t = lua.create_table()?;
            t.set("count", w.beat)?;
            t.set("bpm", w.bpm)?;
            t.set("sure", w.sure)?;
            t.set("loudness", w.loudness)?;
            Ok(t)
        });

        let allowed = |p: &str| m.permissions.iter().any(|x| x == p);
        let (lyrics, cover) = (allowed("lyrics"), allowed("cover"));
        // state, then the lines when it is "ready"
        add!("lyrics", |lua, w, (): ()| {
            if !lyrics {
                return Err(mlua::Error::runtime("sr.lyrics needs permissions = [\"lyrics\"]"));
            }
            let w = w.world.borrow();
            let Some(l) = &w.lyrics else { return Ok((w.lyrics_state, None)) };
            let t = lua.create_table()?;
            t.set("source", l.source.as_str())?;
            t.set("instrumental", l.instrumental)?;
            for l in &l.lines {
                let line = lua.create_table()?;
                line.set("text", l.text.as_str())?;
                line.set("start", l.start)?;
                line.set("stop", l.stop)?;
                let words = lua.create_table()?;
                for x in &l.words {
                    let word = lua.create_table()?;
                    word.set("text", x.text.as_str())?;
                    word.set("start", x.start)?;
                    word.set("stop", x.stop)?;
                    words.push(word)?;
                }
                line.set("words", words)?;
                t.push(line)?;
            }
            Ok((w.lyrics_state, Some(t)))
        });
        let translate = allowed("translate");
        // state, then one text for each line of sr.lyrics() when it is "ready". No language stops it.
        add!("translation", |_l, w, language: Option<String>| {
            if !translate {
                return Err(mlua::Error::runtime("sr.translation needs permissions = [\"lyrics\", \"translate\"]"));
            }
            let language = language.map(|l| l.chars().filter(|c| c.is_alphabetic() || " ()-".contains(*c)).take(40).collect::<String>()).filter(|l| !l.is_empty());
            let on = language.is_some();
            *w.language.borrow_mut() = language;
            let w = w.world.borrow();
            Ok(if on { (w.translation_state, w.translation.as_ref().map(|t| t.to_vec())) } else { ("off", None) })
        });
        // the song's cover as a picture, or nil until it is there
        add!("cover", |lua, w, blurred: Option<bool>| {
            if !cover {
                return Err(mlua::Error::runtime("sr.cover needs permissions = [\"cover\"]"));
            }
            let Some(c) = w.world.borrow().cover.clone() else { return Ok(None) };
            let mut at = w.cover.get();
            if at.0 != Rc::as_ptr(&c) as usize {
                let mut p = w.pictures.borrow_mut();
                at = (Rc::as_ptr(&c) as usize, p.put("cover", &c.plain).map_err(mlua::Error::runtime)?, p.put("blurred", &c.blurred).map_err(mlua::Error::runtime)?);
                w.cover.set(at);
            }
            let t = lua.create_table()?;
            t.set("id", if blurred == Some(true) { at.2 } else { at.1 })?;
            Ok(Some(t))
        });
        add!("text_width", |_l, w, (text, size, bold): (String, f64, Option<bool>)| {
            w.ruler.set_font_description(Some(&font(size.clamp(4.0, 300.0), bold == Some(true))));
            w.ruler.set_text(&text.chars().take(MAX_TEXT).collect::<String>());
            Ok(w.ruler.size().0 as f64 / pango::SCALE as f64)
        });

        for (name, button) in [("play_pause", "PlayPause"), ("next", "Next"), ("previous", "Previous")] {
            let w = i.clone();
            sr.set(name, lua.create_function(move |_, ()| Ok(w.asks.borrow_mut().push(Ask::Press(button))))?)?;
        }
        let full = m.window.full;
        add!("full_screen", |_l, w, (on, main): (bool, Option<bool>)| {
            if !full {
                return Err(mlua::Error::runtime("sr.full_screen needs full = true under [window]"));
            }
            w.asks.borrow_mut().push(Ask::Full { on, main: main == Some(true) });
            Ok(())
        });
        add!("icon", |_l, w, (name, x, y, size, c): (String, f64, f64, f64, Option<String>)| {
            let name = ICONS.iter().find(|i| **i == name).ok_or_else(|| mlua::Error::runtime(format!("there is no icon called {name}")))?;
            push(&w, Item { at: Rect { x, y, w: size, h: size }, color: color(c)?, what: What::Icon(name) })
        });
        add!("seek", |_l, w, to: f64| {
            if to.is_finite() {
                w.asks.borrow_mut().push(Ask::Seek(to));
            }
            Ok(())
        });

        add!("setting", |lua, w, key: String| match w.settings.borrow().get(&key) {
            Some(v) => to_lua(lua, v),
            None => Err(mlua::Error::runtime(format!("there is no setting called {key}"))),
        });
        add!("load_value", |lua, w, key: String| w.saved.borrow().get(&key).map_or(Ok(Value::Nil), |v| to_lua(lua, v)));
        add!("save_value", |_l, w, (key, v): (String, Value)| {
            let v = match v {
                Value::Nil => Json::Null,
                Value::Boolean(b) => json!(b),
                Value::Integer(n) => json!(n),
                Value::Number(n) => json!(n),
                Value::String(s) if s.as_bytes().len() <= MAX_TEXT => json!(s.to_string_lossy()),
                _ => return Err(mlua::Error::runtime("only short text, numbers and true/false can be saved")),
            };
            let mut all = w.saved.borrow_mut();
            if all.len() >= 200 && !all.contains_key(&key) {
                return Err(mlua::Error::runtime("at most 200 values can be saved"));
            }
            all.insert(key.chars().take(100).collect(), v);
            w.saved_dirty.set(true);
            Ok(())
        });

        fn push(w: &Inner, it: Item) -> mlua::Result<()> {
            let ok = [it.at.x, it.at.y, it.at.w, it.at.h].iter().all(|v| v.is_finite());
            let mut all = w.items.borrow_mut();
            if !ok || all.len() >= MAX_ITEMS {
                return Err(mlua::Error::runtime(if ok { "too many things drawn at once" } else { "a position is not a number" }));
            }
            all.push(it);
            Ok(())
        }
        add!("box", |_l, w, (x, y, bw, h, c, radius): (f64, f64, f64, f64, Option<String>, Option<f64>)| {
            push(&w, Item { at: Rect { x, y, w: bw, h }, color: color(c)?, what: What::Box { radius: radius.unwrap_or(0.0) } })
        });
        add!("text", |_l, w, (text, x, y, o): (String, f64, f64, Option<Table>)| {
            let get = |k: &str| -> mlua::Result<Option<f64>> { o.as_ref().map_or(Ok(None), |o| o.get(k)) };
            let size = get("size")?.unwrap_or(16.0).clamp(4.0, 300.0);
            let width = get("width")?.unwrap_or(size * 20.0);
            let bold = o.as_ref().map_or(Ok(None), |o| o.get::<Option<bool>>("bold"))?.unwrap_or(false);
            let align = match o.as_ref().map_or(Ok(None), |o| o.get::<Option<String>>("align"))?.as_deref() {
                Some("center") => 1,
                Some("right") => 2,
                _ => 0,
            };
            let c = color(o.as_ref().map_or(Ok(None), |o| o.get::<Option<String>>("color"))?)?;
            let fill = get("fill")?.unwrap_or(0.0).clamp(0.0, 1.0);
            let fill_color = color(o.as_ref().map_or(Ok(None), |o| o.get::<Option<String>>("fill_color"))?)?;
            let soft = get("soft")?.unwrap_or(0.0).clamp(0.0, 1000.0);
            let blur = get("blur")?.unwrap_or(0.0).clamp(0.0, 30.0);
            let glow = get("glow")?.unwrap_or(0.0).clamp(0.0, 1.0);
            let zoom = get("zoom")?.unwrap_or(1.0).clamp(0.2, 4.0);
            let text: String = text.chars().take(MAX_TEXT).collect();
            // one line, cut with an ellipsis at the width
            push(&w, Item { at: Rect { x, y, w: width, h: (size * 1.5).ceil() }, color: c, what: What::Text { text, size, bold, align, fill, fill_color, soft, blur, glow, zoom } })
        });

        // sr.load("cat.png", {frames = 8}) or sr.load(sr.setting("file"), {green = true})
        add!("load", |lua, w, (file, o): (String, Option<Table>)| {
            let frames = o.as_ref().map_or(Ok(None), |o| o.get::<Option<usize>>("frames"))?.unwrap_or(1).clamp(1, 64);
            let green = o.as_ref().map_or(Ok(None), |o| o.get::<Option<bool>>("green"))?.unwrap_or(false);
            // only its own pictures, or a file the person picked in a setting
            let picked = w.settings.borrow().values().any(|v| v.as_str() == Some(&file)) && file.starts_with('/');
            let id = w.pictures.borrow_mut().load(&file, picked, frames, green).map_err(mlua::Error::runtime)?;
            let t = lua.create_table()?;
            t.set("id", id)?;
            Ok(t)
        });
        // frames, width, height. Frames is 0 while a video is still being prepared.
        add!("picture_size", |_l, w, p: Table| Ok(w.pictures.borrow().size(p.get("id")?)));
        add!("picture", |_l, w, (p, x, y, bw, h, o): (Table, f64, f64, f64, f64, Option<Table>)| {
            let id = p.get("id")?;
            let n = w.pictures.borrow().size(id).0;
            if n == 0 {
                return Ok(());
            }
            let frame = o.as_ref().map_or(Ok(None), |o| o.get::<Option<f64>>("frame"))?.unwrap_or(0.0);
            let alpha = o.as_ref().map_or(Ok(None), |o| o.get::<Option<f64>>("alpha"))?.unwrap_or(1.0).clamp(0.0, 1.0);
            let frame = (frame.max(0.0) as usize) % n;
            let radius = o.as_ref().map_or(Ok(None), |o| o.get::<Option<f64>>("radius"))?.unwrap_or(0.0);
            let version = w.pictures.borrow().version(id);
            let shade = o.as_ref().map_or(Ok(None), |o| o.get::<Option<f64>>("shade"))?.unwrap_or(0.0).clamp(0.0, 1.0);
            push(&w, Item { at: Rect { x, y, w: bw, h }, color: [1.0, 1.0, 1.0, alpha], what: What::Picture { id, frame, version, radius, shade } })
        });

        sr.set_readonly(true);
        lua.globals().set("sr", sr)?;
        lua.globals().set("print", lua.create_function(|_, s: String| Ok(eprintln!("  script: {}", s.chars().take(500).collect::<String>())))?)?;
        lua.sandbox(true)?;
        let w = i.clone();
        lua.set_interrupt(move |_| if cpu_time() > w.deadline.get() { Err(mlua::Error::runtime("took too long")) } else { Ok(VmState::Continue) });
        self.limited(START_LIMIT, || lua.load(code).set_name("=main.luau").exec())
    }

    fn limited<R>(&self, limit: Duration, f: impl FnOnce() -> mlua::Result<R>) -> mlua::Result<R> {
        let (began, spare) = (cpu_time(), self.inner.spare.get());
        self.inner.deadline.set(began + limit + spare);
        let r = f();
        self.inner.spare.set((spare + limit).saturating_sub(cpu_time() - began).min(SAVED_LIMIT));
        self.inner.items.borrow_mut().shrink_to(MAX_ITEMS);
        r
    }

    pub fn set_world(&self, w: World) {
        *self.inner.world.borrow_mut() = w;
    }
    /// The drawing area changed, by going full screen or back.
    pub fn resize(&self, w: f64, h: f64, full: bool, inside: bool) -> Result<(), String> {
        self.inner.size.set((w, h, full, inside));
        self.event("on_resize", ())
    }
    pub fn set_settings(&self, s: Map<String, Json>) {
        *self.inner.settings.borrow_mut() = s;
    }

    /// Calls on_song, on_play, on_seek, on_setting, on_click... when the script has it.
    pub fn event(&self, name: &str, args: impl mlua::IntoLuaMulti) -> Result<(), String> {
        let f: Option<Function> = self.lua.globals().get(name).unwrap_or(None);
        let Some(f) = f else { return Ok(()) };
        let r = self.limited(FRAME_LIMIT, || f.call::<()>(args)).map_err(|e| e.to_string());
        self.inner.items.borrow_mut().clear(); // drawing belongs in on_frame
        r
    }

    /// Runs on_frame. Gives the drawing and the seconds to the next one, none meaning "when something happens".
    pub fn frame(&self) -> Result<(Vec<Item>, Option<f64>), String> {
        self.inner.items.borrow_mut().clear();
        let f: Function = self.lua.globals().get("on_frame").map_err(|_| "there is no on_frame function".to_string())?;
        let next = self.limited(FRAME_LIMIT, || f.call::<Option<f64>>(())).map_err(|e| e.to_string())?;
        Ok((std::mem::take(&mut *self.inner.items.borrow_mut()), next.filter(|n| n.is_finite())))
    }

    pub fn language(&self) -> Option<String> {
        self.inner.language.borrow().clone()
    }
    pub fn asks(&self) -> Vec<Ask> {
        std::mem::take(&mut *self.inner.asks.borrow_mut())
    }
    /// The saved values, when they changed.
    pub fn saved(&self) -> Option<Map<String, Json>> {
        self.inner.saved_dirty.replace(false).then(|| self.inner.saved.borrow().clone())
    }
    pub fn pictures(&self) -> std::cell::RefMut<'_, Pictures> {
        self.inner.pictures.borrow_mut()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(code: &str) -> Result<Script, String> {
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("spicerack-test-{n}-{:?}", std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("extension.toml"), "name='t'\nauthor='a'\nlicense='MIT'\napi=1\n[window]\nwidth=100\nheight=100").unwrap();
        std::fs::write(dir.join("main.luau"), code).unwrap();
        let s = Script::load(&dir, &Manifest::read(&dir)?, Map::new(), Map::new(), dir.clone(), World { position: 7.0, ..World::default() });
        std::fs::remove_dir_all(&dir).unwrap();
        s
    }

    #[test]
    fn a_script_draws_and_says_when_to_come_back() {
        let s = run("function on_frame() sr.box(1, 2, 3, 4, '#ff0000') return 0.5 end").unwrap();
        let (items, next) = s.frame().unwrap();
        assert_eq!((items.len(), items[0].color, next), (1, [1.0, 0.0, 0.0, 1.0], Some(0.5)));
    }

    #[test]
    fn a_script_knows_the_song_while_it_starts() {
        let s = run("local at = sr.position() function on_frame() return at end").unwrap();
        assert_eq!(s.frame().unwrap().1, Some(7.0));
    }

    #[test]
    fn a_script_sees_its_new_size() {
        let s = run("function on_frame() local w, h, full = sr.size() sr.box(0, 0, w, if full then h else 1) end").unwrap();
        assert_eq!(s.frame().unwrap().0[0].at.h, 1.0);
        s.resize(1920.0, 1080.0, true, false).unwrap();
        assert_eq!(s.frame().unwrap().0[0].at, Rect { x: 0.0, y: 0.0, w: 1920.0, h: 1080.0 });
    }

    #[test]
    fn endless_work_is_stopped() {
        let t = std::time::Instant::now();
        assert!(run("while true do end").err().unwrap().contains("took too long"));
        let s = run("function on_frame() pcall(function() while true do end end) while true do end end").unwrap();
        assert!(s.frame().unwrap_err().contains("took too long"));
        let s = run("function on_frame() string.find(string.rep('a', 5000), string.rep('a?', 5000) .. 'b') end").unwrap();
        assert!(s.frame().is_err());
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn memory_is_limited() {
        assert!(run("local t = {} for i = 1, 1e9 do t[i] = string.rep('x', 100000) .. i end").is_err());
    }

    #[test]
    fn the_computer_is_out_of_reach() {
        for code in ["io.open('/etc/passwd')", "os.execute('id')", "require('fs')", "sr.load('/etc/passwd')", "sr.load('../x.png')", "sr.beat()", "sr.box = nil", "loadstring('x')()"] {
            assert!(run(code).is_err(), "{code} was allowed");
        }
    }

    #[test]
    fn only_changes_are_damaged() {
        let it = |x: f64| Item { at: Rect { x, y: 0.0, w: 10.0, h: 10.0 }, color: [1.0; 4], what: What::Box { radius: 0.0 } };
        assert!(damage(&[it(0.0), it(50.0)], &[it(0.0), it(50.0)]).is_empty());
        assert_eq!(damage(&[it(0.0), it(50.0)], &[it(0.0), it(55.0)]), vec![Rect { x: 50.0, y: 0.0, w: 15.0, h: 10.0 }]);
        assert_eq!(damage(&[it(0.0)], &[]), vec![it(0.0).at]);
    }
}
