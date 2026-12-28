//! `spicerack try FOLDER OUT.png [name=value ...]`: runs an extension against a pretend player, without a
//! screen or a real player. Reports its cost and saves four moments side by side.
use crate::ext::{cpu_time, Manifest, Script, World};
use crate::mpris::Song;
use crate::online;
use crate::window::Canvas;
use cairo::{Context, Format, ImageSurface};
use serde_json::{json, Map, Value as Json};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

const HELP: &str = "spicerack try FOLDER OUT.png [full=1920x1080 title=X artist=X length=200 at=30 cover=URL seconds=8 bpm=120 paused=true quiet=true] [set.KEY=VALUE]";

pub fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let [dir, out, rest @ ..] = args else { return Err(HELP.into()) };
    let dir = Path::new(dir);
    let opt: HashMap<&str, &str> = rest.iter().filter_map(|a| a.split_once('=')).collect();
    let text = |k: &str, or: &str| opt.get(k).copied().unwrap_or(or).to_string();
    let num = |k: &str, or: f64| opt.get(k).and_then(|v| v.parse::<f64>().ok()).unwrap_or(or);

    let m = Manifest::read(dir)?;
    let mut set: Map<String, Json> = m.setting.iter().map(|s| (s.key.clone(), s.default.clone())).collect();
    for (k, v) in opt.iter().filter_map(|(k, v)| Some((k.strip_prefix("set.")?, v))) {
        set.insert(k.to_string(), serde_json::from_str(v).unwrap_or(json!(v)));
    }
    let set_language = set.get("translate").and_then(|v| v.as_str()).unwrap_or("English").to_string();
    let cache = crate::home("XDG_CACHE_HOME", ".cache");
    let song = Song { id: "/try".into(), title: text("title", "Test Song"), artist: text("artist", "Test Artist"), album: String::new(), cover: text("cover", ""), length: num("length", 200.0), bpm: num("bpm", 120.0) };
    let wants = |p: &str| m.permissions.iter().any(|x| x == p);
    let mut world = World { song, has_player: true, playing: !opt.contains_key("paused"), bpm: num("bpm", 120.0), sure: 0.5, loudness: 0.1, quiet: opt.contains_key("quiet"), lyrics_state: "searching", ..World::default() };
    let s = Script::load(dir, &m, set, Map::new(), cache.clone(), world.clone())?;
    let call = |w: &World, event: &str| {
        s.set_world(w.clone());
        s.event(event, ())
    };
    if wants("lyrics") {
        world.lyrics = online::lyrics(&world.song, &cache)?.map(Rc::new);
        world.lyrics_state = if world.lyrics.is_some() { "ready" } else { "none" };
        let l = world.lyrics.as_ref();
        println!("lyrics: {}, {} lines, word times: {}", world.lyrics_state, l.map_or(0, |l| l.lines.len()), l.is_some_and(|l| l.lines.iter().any(|l| l.words.len() > 1)));
    }
    if wants("cover") && !world.song.cover.is_empty() {
        world.cover = online::cover(&world.song.cover, &cache)?.map(Rc::new);
    }
    if let (Some(l), Some(how)) = (&world.lyrics, opt.get("translation")) {
        // "real" asks Gemini, anything else shows made-up text of the usual length
        let lines: Vec<String> = l.lines.iter().map(|l| l.text.clone()).collect();
        let to = set_language.clone();
        let t = if *how == "real" { online::translation(&world.song, &lines, &to, &cache)? } else { Some(lines.iter().map(|l| format!("«{}»", l.to_uppercase())).collect()) };
        world.translation_state = if t.is_some() { "ready" } else { "none" };
        world.translation = t.map(Rc::new);
    }
    world.position = num("at", 30.0);
    call(&world, "on_song")?;
    call(&world, "on_lyrics")?;
    call(&world, "on_cover")?;
    call(&world, "on_translation")?;
    let began = Instant::now();
    while s.pictures().waiting() && began.elapsed() < Duration::from_secs(60) {
        s.pictures().collect()?;
        std::thread::sleep(Duration::from_millis(50));
    }

    let full = opt.get("full").and_then(|f| f.split_once('x')).and_then(|(w, h)| Some((w.parse::<i32>().ok()?.clamp(100, 8000), h.parse::<i32>().ok()?.clamp(100, 8000))));
    let (w, h) = full.unwrap_or((m.window.width as i32, m.window.height as i32));
    if full.is_some() {
        s.resize(w as f64, h as f64, !opt.contains_key("inside"), opt.contains_key("inside"))?;
    }
    // big ones are saved one moment only
    let count = if full.is_some() { 1 } else { 4 };
    let wide = (w + 10) * count - 10;
    let mut canvas = Canvas::new(ImageSurface::create(Format::ARgb32, w, h)?);
    let strip = ImageSurface::create(Format::ARgb32, wide, h)?;
    let paper = Context::new(&strip)?;
    paper.set_source_rgb(0.16, 0.17, 0.2);
    paper.paint()?;
    let (seconds, start) = (num("seconds", 8.0).clamp(0.5, 600.0), world.position);
    let gap = 1.0 / if world.quiet { m.window.fps.min(5.0) } else { m.window.fps };
    let (mut t, mut frames, mut pixels, mut worst, mut shots) = (0.0, 0u32, 0i64, Duration::ZERO, 0);
    let mut total = Duration::ZERO;
    while t < seconds && frames < 100_000 {
        world.position = start + if world.playing { t } else { 0.0 };
        world.beat = world.position * world.bpm / 60.0;
        world.loudness = 0.05 + 0.15 * (-world.beat.fract() * 4.0).exp(); // like a kick on every beat
        s.set_world(world.clone());
        let c = cpu_time();
        let (items, next) = s.frame()?;
        let areas = canvas.paint(items, 1.0, &mut s.pictures())?;
        let took = cpu_time() - c;
        total += took;
        if frames > 0 {
            worst = worst.max(took); // the first one sets everything up
        }
        frames += 1;
        pixels += areas.iter().map(|a| a.2 as i64 * a.3 as i64).sum::<i64>();
        let due = next.filter(|_| world.playing).map_or(seconds, |n| t + n.max(gap));
        // what stays on show until the next frame is what a moment looks like
        while shots < count && (due > seconds * (shots as f64 + 0.5) / count as f64 || due >= seconds) {
            paper.set_source_surface(&canvas.surface, (shots * (w + 10)) as f64, 0.0)?;
            paper.paint()?;
            shots += 1;
        }
        t = due;
    }
    drop(paper);
    strip.flush();
    let mut px = Vec::with_capacity((strip.width() * h * 3) as usize);
    let stride = strip.stride() as usize;
    strip.with_data(|d| {
        for row in d.chunks_exact(stride) {
            row[..wide as usize * 4].chunks_exact(4).for_each(|p| px.extend([p[2], p[1], p[0]]));
        }
    })?;
    image::save_buffer(out, &px, wide as u32, h as u32, image::ExtendedColorType::Rgb8)?;
    println!(
        "{}: {:.2}% of one core, {:.1} frames a second, slowest frame {:.1} ms, {:.0}% of the area repainted per frame",
        m.name,
        total.as_secs_f64() / seconds * 100.0,
        frames as f64 / seconds,
        worst.as_secs_f64() * 1000.0,
        pixels as f64 / frames as f64 / (w * h) as f64 * 100.0
    );
    Ok(())
}
