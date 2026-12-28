//! Pictures and short animations for extensions, prepared once and kept small.
use cairo::{Context, Filter, Format, ImageSurface};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, Receiver};

const MAX_FRAMES: usize = 48;
const VIDEO_HEIGHT: usize = 240;

struct Picture {
    from: (String, usize, bool),
    frames: Vec<ImageSurface>,
    /// Frames drawn at the size they are shown, so scaling happens once.
    scaled: HashMap<(usize, i32, i32, u8, i32), ImageSurface>,
    waiting: Option<Receiver<Result<PathBuf, String>>>,
    /// Goes up when the picture is replaced, so the drawing counts as changed.
    pub version: u32,
}

pub struct Pictures {
    dir: PathBuf,
    cache: PathBuf,
    all: Vec<Picture>,
}

impl Pictures {
    pub fn new(dir: PathBuf, cache: PathBuf) -> Self {
        Pictures { dir, cache, all: vec![] }
    }

    /// Own pictures load at once. A file the person picked is turned into frames in the background.
    pub fn load(&mut self, file: &str, picked: bool, frames: usize, green: bool) -> Result<usize, String> {
        let from = (file.to_string(), frames, green);
        if let Some(i) = self.all.iter().position(|p| p.from == from) {
            return Ok(i);
        }
        // shortcut: pictures stay loaded until the extension restarts, add unloading if scripts swap many
        if self.all.len() >= 32 {
            return Err("at most 32 pictures can be loaded".into());
        }
        let mut p = Picture { from, frames: vec![], scaled: HashMap::new(), waiting: None, version: 0 };
        if picked {
            let (tx, rx) = channel();
            let (file, cache) = (PathBuf::from(file), self.cache.clone());
            std::thread::spawn(move || tx.send(convert(&file, &cache, green)));
            p.waiting = Some(rx);
        } else {
            let path = self.dir.join(file).canonicalize().map_err(|e| format!("{file}: {e}"))?;
            if !path.starts_with(self.dir.canonicalize().map_err(|e| e.to_string())?) {
                return Err(format!("{file} is outside the extension's folder"));
            }
            let img = image::open(&path).map_err(|e| format!("{file}: {e}"))?.to_rgba8();
            let (w, h) = (img.width() as usize / frames, img.height() as usize);
            for f in 0..frames {
                let mut px = Vec::with_capacity(w * h * 4);
                for y in 0..h {
                    let row = (y * img.width() as usize + f * w) * 4;
                    px.extend_from_slice(&img.as_raw()[row..row + w * 4]);
                }
                p.frames.push(surface(&px, w, h)?);
            }
        }
        self.all.push(p);
        Ok(self.all.len() - 1)
    }

    /// Puts a picture made by the host, such as the cover, in the place kept under this name.
    pub fn put(&mut self, name: &str, (px, w, h): &(Vec<u8>, usize, usize)) -> Result<usize, String> {
        let s = surface(px, *w, *h)?;
        let from = (format!(":{name}"), 0, false);
        let i = self.all.iter().position(|p| p.from == from).unwrap_or(self.all.len());
        if i == self.all.len() {
            self.all.push(Picture { from, frames: vec![], scaled: HashMap::new(), waiting: None, version: 0 });
        }
        let p = &mut self.all[i];
        p.frames = vec![s];
        p.scaled.clear();
        p.version += 1;
        Ok(i)
    }

    pub fn version(&self, id: usize) -> u32 {
        self.all.get(id).map_or(0, |p| p.version)
    }

    pub fn size(&self, id: usize) -> (usize, i32, i32) {
        self.all.get(id).and_then(|p| p.frames.first().map(|f| (p.frames.len(), f.width(), f.height()))).unwrap_or((0, 0, 0))
    }

    pub fn waiting(&self) -> bool {
        self.all.iter().any(|p| p.waiting.is_some())
    }

    /// Takes in finished videos. True when one became ready.
    pub fn collect(&mut self) -> Result<bool, String> {
        let mut ready = false;
        for p in &mut self.all {
            let Some(done) = p.waiting.as_ref().and_then(|rx| rx.try_recv().ok()) else { continue };
            p.waiting = None;
            let raw = std::fs::read(done?).map_err(|e| e.to_string())?;
            let (head, body) = raw.split_at(8.min(raw.len()));
            let n = |i: usize| head.get(i..i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
            let (w, h) = (n(0), n(4));
            if w == 0 || h == 0 || w > 4000 || h > VIDEO_HEIGHT {
                return Err("the prepared video is damaged".into());
            }
            for f in body.chunks_exact(w * h * 4).take(MAX_FRAMES) {
                p.frames.push(surface(f, w, h)?);
            }
            ready = true;
        }
        Ok(ready)
    }

    pub fn draw(&mut self, cr: &Context, id: usize, frame: usize, w: i32, h: i32, alpha: f64, shade: f64, radius: f64) -> Result<(), cairo::Error> {
        let Some(p) = self.all.get_mut(id) else { return Ok(()) };
        let Some(src) = p.frames.get(frame) else { return Ok(()) };
        if w < 1 || h < 1 || w > 4000 || h > 4000 {
            return Ok(());
        }
        let key = (frame, w, h, (shade * 255.0) as u8, radius.round() as i32);
        if !p.scaled.contains_key(&key) {
            if p.scaled.len() >= MAX_FRAMES + 16 {
                p.scaled.clear();
            }
            let s = ImageSurface::create(Format::ARgb32, w, h)?;
            let c = Context::new(&s)?;
            if radius > 0.0 {
                crate::window::round(&c, crate::ext::Rect { x: 0.0, y: 0.0, w: w as f64, h: h as f64 }, radius);
                c.clip();
            }
            c.scale(w as f64 / src.width() as f64, h as f64 / src.height() as f64);
            c.set_source_surface(src, 0.0, 0.0)?;
            c.source().set_filter(Filter::Good);
            c.source().set_extend(cairo::Extend::Pad); // no fade to nothing at the edges
            c.paint()?;
            if shade > 0.0 {
                c.set_operator(cairo::Operator::Atop); // only where there is picture
                c.set_source_rgba(0.0, 0.0, 0.0, shade);
                c.paint()?;
            }
            drop(c);
            p.scaled.insert(key, s);
        }
        cr.set_source_surface(&p.scaled[&key], 0.0, 0.0)?;
        // whole pixels are copied, not blended or resampled
        cr.source().set_filter(Filter::Fast);
        if alpha >= 1.0 { cr.paint() } else { cr.paint_with_alpha(alpha) }
    }
}

/// Plain RGBA into the premultiplied BGRA that cairo draws.
fn surface(rgba: &[u8], w: usize, h: usize) -> Result<ImageSurface, String> {
    let stride = Format::ARgb32.stride_for_width(w as u32).map_err(|e| e.to_string())? as usize;
    let mut out = vec![0u8; stride * h];
    for (src, dst) in rgba.chunks_exact(w * 4).zip(out.chunks_exact_mut(stride)) {
        for (s, d) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
            let a = s[3] as u32;
            let m = |c: u8| ((c as u32 * a + 127) / 255) as u8;
            d.copy_from_slice(&[m(s[2]), m(s[1]), m(s[0]), s[3]]);
        }
    }
    ImageSurface::create_for_data(out, Format::ARgb32, w as i32, h as i32, stride as i32).map_err(|e| e.to_string())
}

/// Makes a small set of frames from any video or GIF, once per file. The original is not changed.
fn convert(file: &Path, cache: &Path, green: bool) -> Result<PathBuf, String> {
    let meta = std::fs::metadata(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let mut key = std::hash::DefaultHasher::new();
    (file, meta.len(), meta.modified().ok(), green).hash(&mut key);
    let out = cache.join(format!("{:016x}.frames", key.finish()));
    if out.exists() {
        return Ok(out);
    }
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-count_packets", "-show_entries", "stream=width,height,nb_read_packets", "-of", "csv=p=0"])
        .arg(file)
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    let line = String::from_utf8_lossy(&probe.stdout).to_string();
    let n: Vec<usize> = line.trim().split(',').filter_map(|x| x.parse().ok()).collect();
    let [w0, h0, count] = n[..] else { return Err("that file has no picture in it".into()) };
    if w0 == 0 || h0 == 0 || count == 0 {
        return Err("that file has no picture in it".into());
    }
    let h = h0.min(VIDEO_HEIGHT);
    let w = (w0 * h / h0).clamp(1, 960);
    // evenly spread over the whole clip
    let every = count.div_ceil(MAX_FRAMES);
    let mut filter = format!("select='not(mod(n,{every}))',scale={w}:{h}");
    if green {
        filter += ",chromakey=0x00ff00:0.28:0.08,despill=green";
    }
    let done = Command::new("nice")
        .args(["-n", "15", "ffmpeg", "-v", "error", "-nostdin", "-threads", "2", "-i"])
        .arg(file)
        .args(["-vf", &filter, "-fps_mode", "passthrough", "-frames:v", &MAX_FRAMES.to_string(), "-an", "-pix_fmt", "rgba", "-f", "rawvideo", "-"])
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    if !done.status.success() || done.stdout.len() < w * h * 4 {
        return Err(format!("ffmpeg could not read it: {}", String::from_utf8_lossy(&done.stderr).lines().next().unwrap_or("")));
    }
    let mut raw = [(w as u32).to_le_bytes(), (h as u32).to_le_bytes()].concat();
    raw.extend(done.stdout);
    std::fs::create_dir_all(cache).map_err(|e| e.to_string())?;
    let part = out.with_extension(format!("part{}", std::process::id()));
    std::fs::write(&part, raw).and_then(|_| std::fs::rename(&part, &out)).map_err(|e| e.to_string())?;
    Ok(out)
}
