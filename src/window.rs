//! See-through windows drawn by the processor, and what the desktop says about the player's window.
use crate::ext::{damage, Item, Rect, What};
use crate::media::Pictures;
use cairo::{Context, Format, ImageSurface, Operator};
use std::error::Error;
use x11rb::connection::Connection;
use x11rb::properties::{WmHints, WmSizeHints, WmSizeHintsSpecification};
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

type Res<T> = Result<T, Box<dyn Error>>;

x11rb::atom_manager! {
    pub Atoms: AtomsCookie {
        UTF8_STRING, _MOTIF_WM_HINTS, _NET_WM_NAME, _NET_WM_PID, _NET_WM_DESKTOP, _NET_CURRENT_DESKTOP,
        _NET_CLIENT_LIST_STACKING, _NET_WM_STATE, _NET_WM_STATE_HIDDEN, _NET_WM_STATE_BELOW,
        _NET_WM_STATE_SKIP_TASKBAR, _NET_WM_STATE_SKIP_PAGER, _NET_WM_STATE_STICKY,
        _NET_WM_WINDOW_TYPE, _NET_WM_WINDOW_TYPE_UTILITY, _NET_WM_WINDOW_TYPE_NORMAL, _NET_WM_USER_TIME,
        _NET_WM_STATE_MAXIMIZED_VERT, _NET_WM_STATE_MAXIMIZED_HORZ, _NET_FRAME_EXTENTS,
        _NET_WM_STATE_FULLSCREEN, WM_PROTOCOLS, WM_DELETE_WINDOW,
    }
}

/// Whole pixels: x, y, width, height.
pub type Px = (i32, i32, i32, i32);

pub struct Desktop {
    pub conn: RustConnection,
    pub root: Window,
    pub atoms: Atoms,
    visual: Visualid,
    colors: Colormap,
}

impl Desktop {
    pub fn open() -> Res<Desktop> {
        let (conn, n) = x11rb::connect(None)?;
        let screen = conn.setup().roots[n].clone();
        let visual = screen
            .allowed_depths
            .iter()
            .filter(|d| d.depth == 32)
            .flat_map(|d| &d.visuals)
            .find(|v| v.class == VisualClass::TRUE_COLOR)
            .ok_or("the screen has no see-through windows")?
            .visual_id;
        conn.shm_query_version()?.reply()?;
        let colors = conn.generate_id()?;
        conn.create_colormap(ColormapAlloc::NONE, colors, screen.root, visual)?;
        let atoms = Atoms::new(&conn)?.reply()?;
        conn.change_window_attributes(screen.root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE))?;
        Ok(Desktop { root: screen.root, atoms, visual, colors, conn })
    }

    fn numbers(&self, w: Window, prop: Atom) -> Vec<u32> {
        let r = self.conn.get_property(false, w, prop, AtomEnum::ANY, 0, 4096).ok().and_then(|c| c.reply().ok());
        r.and_then(|r| r.value32().map(|v| v.collect())).unwrap_or_default()
    }

    pub fn place(&self, w: Window) -> Option<Px> {
        let g = self.conn.get_geometry(w).ok()?.reply().ok()?;
        let p = self.conn.translate_coordinates(w, self.root, 0, 0).ok()?.reply().ok()?;
        Some((p.dst_x as i32, p.dst_y as i32, g.width as i32, g.height as i32))
    }

    /// The biggest window that belongs to the player.
    pub fn player_window(&self, name: &str, pid: u32) -> Option<Window> {
        let short = name.split('.').next().unwrap_or(name).to_lowercase();
        let all = self.numbers(self.root, self.atoms._NET_CLIENT_LIST_STACKING);
        let found = all.into_iter().filter(|&w| {
            let class = self.conn.get_property(false, w, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256).ok().and_then(|c| c.reply().ok());
            class.is_some_and(|c| String::from_utf8_lossy(&c.value).to_lowercase().contains(&short))
                || (pid != 0 && self.numbers(w, self.atoms._NET_WM_PID).first() == Some(&pid))
        });
        let w = found.max_by_key(|&w| self.place(w).map_or(0, |p| p.2 * p.3))?;
        let mask = EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE;
        self.conn.change_window_attributes(w, &ChangeWindowAttributesAux::new().event_mask(mask)).ok()?;
        Some(w)
    }

    /// Height of the title bar above a window's content.
    pub fn title_bar(&self, w: Window) -> i32 {
        self.numbers(w, self.atoms._NET_FRAME_EXTENTS).get(2).map_or(0, |&t| t.min(200) as i32)
    }
    pub fn maximized(&self, w: Window) -> bool {
        let s = self.numbers(w, self.atoms._NET_WM_STATE);
        s.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_HORZ) || s.contains(&self.atoms._NET_WM_STATE_FULLSCREEN)
    }
    pub fn maximize(&self, w: Window, on: bool) -> Res<()> {
        let a = &self.atoms;
        let data = [on as u32, a._NET_WM_STATE_MAXIMIZED_HORZ, a._NET_WM_STATE_MAXIMIZED_VERT, 2, 0];
        let m = ClientMessageEvent::new(32, w, a._NET_WM_STATE, data);
        self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, m)?;
        Ok(())
    }
    /// Asks the window manager to give another program's window this place.
    pub fn reshape(&self, w: Window, (x, y, wide, high): Px) -> Res<()> {
        self.conn.configure_window(w, &ConfigureWindowAux::new().x(x).y(y).width(wide.max(1) as u32).height(high.max(1) as u32))?;
        Ok(())
    }

    pub fn hidden(&self, w: Window) -> bool {
        let desk = self.numbers(w, self.atoms._NET_WM_DESKTOP);
        let now = self.numbers(self.root, self.atoms._NET_CURRENT_DESKTOP);
        self.numbers(w, self.atoms._NET_WM_STATE).contains(&self.atoms._NET_WM_STATE_HIDDEN)
            || matches!((desk.first(), now.first()), (Some(a), Some(b)) if a != b && *a != u32::MAX)
    }

    /// Whether an extension at this place can be seen: its player is on show there, or for a
    /// free-standing one, no window covers all of it.
    pub fn sight(&self, player: Option<Window>, me: Window, own: &[Window], area: Px) -> bool {
        let all = self.numbers(self.root, self.atoms._NET_CLIENT_LIST_STACKING);
        let base = player.unwrap_or(me);
        if player.is_some_and(|w| self.hidden(w)) {
            return false;
        }
        let above = all.iter().position(|&w| w == base).map_or(all.len(), |i| i + 1);
        let mut front = all[above..].iter().filter(|w| !own.contains(w) && !self.hidden(**w)).filter_map(|&w| self.place(w));
        // a new window starts on top of everything, so on a player anything in front has to hide it
        !front.any(|w| if player.is_some() { overlaps(w, area) } else { covers(w, area) })
    }

    /// The monitor this place is on, or the main one.
    pub fn monitor(&self, of: Option<Px>) -> Px {
        let all = self.conn.randr_get_monitors(self.root, true).ok().and_then(|c| c.reply().ok()).map(|r| r.monitors).unwrap_or_default();
        let here = of.map(|p| (p.0 + p.2 / 2, p.1 + p.3 / 2)).and_then(|(x, y)| {
            all.iter().find(|m| (m.x as i32..m.x as i32 + m.width as i32).contains(&x) && (m.y as i32..m.y as i32 + m.height as i32).contains(&y))
        });
        let m = here.or(all.iter().find(|m| m.primary)).or(all.first());
        m.map_or((0, 0, 1920, 1080), |m| (m.x as i32, m.y as i32, m.width as i32, m.height as i32))
    }
}

fn overlaps(w: Px, a: Px) -> bool {
    w.0 < a.0 + a.2 && a.0 < w.0 + w.2 && w.1 < a.1 + a.3 && a.1 < w.1 + w.3
}
fn covers(w: Px, a: Px) -> bool {
    w.0 <= a.0 && w.1 <= a.1 && w.0 + w.2 >= a.0 + a.2 && w.1 + w.3 >= a.1 + a.3
}

/// Where a player has to be so that a panel this wide fits next to it on the monitor, or nothing if it does already.
pub fn make_room(player: Px, panel: i32, right: bool, monitor: Px) -> Option<Px> {
    const LEAST: i32 = 800;
    let (x, y, w, h) = player;
    let (from, to) = if right { (monitor.0, monitor.0 + monitor.2 - panel) } else { (monitor.0 + panel, monitor.0 + monitor.2) };
    if x >= from && x + w <= to {
        return None;
    }
    // first narrower, then moved over when that would get too small
    let (mut left, mut end) = (x.max(from), (x + w).min(to));
    if end - left < LEAST.min(w) {
        if right { left = (end - LEAST.min(w)).max(from) } else { end = (left + LEAST.min(w)).min(to) }
    }
    Some((left, y, end - left, h))
}

/// A drawing that repaints only what changed.
pub struct Canvas {
    pub surface: ImageSurface,
    drawn: Vec<Item>,
    fresh: bool,
    words: Words,
}

impl Canvas {
    pub fn new(surface: ImageSurface) -> Self {
        Canvas { surface, drawn: vec![], fresh: true, words: Words::default() }
    }

    /// Gives the areas that were repainted.
    pub fn paint(&mut self, items: Vec<Item>, scale: f64, pics: &mut Pictures) -> Res<Vec<Px>> {
        let size = (self.surface.width(), self.surface.height());
        let all = Rect { x: 0.0, y: 0.0, w: size.0 as f64 / scale, h: size.1 as f64 / scale };
        let areas = if self.fresh { vec![all] } else { damage(&self.drawn, &items) };
        self.fresh = false;
        let cr = Context::new(&self.surface)?;
        let mut done = vec![];
        for r in areas {
            let x = ((r.x * scale).floor() as i32 - 1).max(0);
            let y = ((r.y * scale).floor() as i32 - 1).max(0);
            let w = ((((r.x + r.w) * scale).ceil() as i32).saturating_add(1)).min(size.0) - x;
            let h = ((((r.y + r.h) * scale).ceil() as i32).saturating_add(1)).min(size.1) - y;
            if w <= 0 || h <= 0 {
                continue;
            }
            cr.save()?;
            cr.rectangle(x as f64, y as f64, w as f64, h as f64);
            cr.clip();
            cr.set_operator(Operator::Clear);
            cr.paint()?;
            cr.set_operator(Operator::Over);
            cr.scale(scale, scale);
            let area = Rect { x: x as f64 / scale, y: y as f64 / scale, w: w as f64 / scale, h: h as f64 / scale };
            for it in items.iter().filter(|i| i.area().touches(area)) {
                draw(&cr, it, scale, pics, &mut self.words)?;
            }
            cr.restore()?;
            done.push((x, y, w, h));
        }
        drop(cr);
        self.surface.flush();
        self.words.tidy();
        self.drawn = items;
        Ok(done)
    }
}

/// Keys an extension can use while it fills the screen.
pub const KEYS: [(u32, &str); 5] = [(0x20, "space"), (0xff51, "left"), (0xff53, "right"), (0x66, "f"), (0x6c, "l")];
const ESCAPE: u32 = 0xff1b;

impl Desktop {
    /// The name of a pressed key, "escape" or one of KEYS.
    pub fn key(&self, code: u8) -> Option<&'static str> {
        let r = self.conn.get_keyboard_mapping(code, 1).ok()?.reply().ok()?;
        let sym = *r.keysyms.first()?;
        if sym == ESCAPE { Some("escape") } else { KEYS.iter().find(|k| k.0 == sym).map(|k| k.1) }
    }
    pub fn wants_close(&self, e: &ClientMessageEvent) -> bool {
        e.type_ == self.atoms.WM_PROTOCOLS && e.data.as_data32()[0] == self.atoms.WM_DELETE_WINDOW
    }
}

pub enum Kind {
    /// On the player's window. The window manager keeps it above that window and hides both together.
    On(Window),
    /// By itself, below other windows.
    Free,
    /// Fills a monitor and takes the keyboard.
    Full,
}

pub struct Overlay {
    pub win: Window,
    gc: Gcontext,
    seg: shm::Seg,
    memory: *mut libc::c_void,
    canvas: Canvas,
    pub size: (i32, i32),
    pub at: Option<(i32, i32)>,
    pub shown: bool,
}

impl Overlay {
    pub fn new(d: &Desktop, title: &str, size: (i32, i32), kind: Kind, clicks: bool) -> Res<Overlay> {
        let c = &d.conn;
        let a = &d.atoms;
        let (w, h) = size;
        let win = c.generate_id()?;
        let aux = CreateWindowAux::new().background_pixel(0).border_pixel(0).colormap(d.colors).event_mask(EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::KEY_PRESS);
        c.create_window(32, win, d.root, 0, 0, w as u16, h as u16, 0, WindowClass::INPUT_OUTPUT, d.visual, &aux)?;
        let gc = c.generate_id()?;
        c.create_gc(gc, win, &CreateGCAux::new().graphics_exposures(0))?;
        let set = PropMode::REPLACE;
        c.change_property8(set, win, a._NET_WM_NAME, a.UTF8_STRING, format!("SpiceRack {title}").as_bytes())?;
        c.change_property8(set, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"spicerack-overlay\0SpiceRack\0")?;
        let full = matches!(kind, Kind::Full);
        let sort = if full { a._NET_WM_WINDOW_TYPE_NORMAL } else { a._NET_WM_WINDOW_TYPE_UTILITY };
        c.change_property32(set, win, a._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[sort])?;
        // without this, closing one window from outside would end the whole program
        c.change_property32(set, win, a.WM_PROTOCOLS, AtomEnum::ATOM, &[a.WM_DELETE_WINDOW])?;
        c.change_property32(set, win, a._MOTIF_WM_HINTS, a._MOTIF_WM_HINTS, &[2, 0, 0, 0, 0])?; // no frame
        if !full {
            c.change_property32(set, win, a._NET_WM_USER_TIME, AtomEnum::CARDINAL, &[0])?; // never takes the keyboard
        }
        let mut state = vec![a._NET_WM_STATE_SKIP_TASKBAR, a._NET_WM_STATE_SKIP_PAGER];
        match kind {
            Kind::On(p) => c.change_property32(set, win, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[p])?,
            Kind::Full => c.change_property32(set, win, a._NET_WM_STATE, AtomEnum::ATOM, &[a._NET_WM_STATE_FULLSCREEN])?,
            Kind::Free => {
                state.extend([a._NET_WM_STATE_BELOW, a._NET_WM_STATE_STICKY]);
                c.change_property32(set, win, a._NET_WM_DESKTOP, AtomEnum::CARDINAL, &[u32::MAX])?
            }
        };
        if !full {
            c.change_property32(set, win, a._NET_WM_STATE, AtomEnum::ATOM, &state)?;
        }
        WmHints { input: Some(full), ..WmHints::new() }.set(c, win)?;
        if !clicks && !full {
            c.shape_rectangles(shape::SO::SET, shape::SK::INPUT, ClipOrdering::UNSORTED, win, 0, 0, &[])?;
        }

        let stride = w * 4;
        let bytes = (stride * h) as usize;
        let (seg, memory) = unsafe {
            let id = libc::shmget(libc::IPC_PRIVATE, bytes, libc::IPC_CREAT | 0o600);
            if id < 0 {
                return Err("no shared memory left".into());
            }
            let memory = libc::shmat(id, std::ptr::null(), 0);
            let seg = c.generate_id()?;
            let attached = c.shm_attach(seg, id as u32, true).map_err(|e| e.to_string()).and_then(|k| k.check().map_err(|e| e.to_string()));
            libc::shmctl(id, libc::IPC_RMID, std::ptr::null_mut()); // freed once both sides let go
            if memory as isize == -1 {
                return Err("shared memory failed".into());
            }
            attached?;
            (seg, memory)
        };
        // shmat gives zeroed memory that lives until Drop, after the surface is finished
        let surface = unsafe { ImageSurface::create_for_data_unsafe(memory as *mut u8, Format::ARgb32, w, h, stride)? };
        Ok(Overlay { win, gc, seg, memory, canvas: Canvas::new(surface), size, at: None, shown: false })
    }

    pub fn move_to(&mut self, d: &Desktop, at: (i32, i32)) -> Res<()> {
        if self.at == Some(at) {
            return Ok(());
        }
        self.at = Some(at);
        let (w, h) = self.size;
        let hints = WmSizeHints {
            position: Some((WmSizeHintsSpecification::UserSpecified, at.0, at.1)),
            size: Some((WmSizeHintsSpecification::UserSpecified, w, h)),
            min_size: Some((w, h)),
            max_size: Some((w, h)),
            ..WmSizeHints::new()
        };
        hints.set_normal_hints(&d.conn, self.win)?;
        d.conn.configure_window(self.win, &ConfigureWindowAux::new().x(at.0).y(at.1))?;
        Ok(())
    }

    pub fn show(&mut self, d: &Desktop, on: bool) -> Res<()> {
        if on != self.shown {
            self.shown = on;
            if on {
                d.conn.map_window(self.win)?;
                self.canvas.fresh = true;
            } else {
                d.conn.unmap_window(self.win)?;
            }
        }
        Ok(())
    }

    pub fn expose(&self, d: &Desktop) -> Res<()> {
        self.send(d, (0, 0, self.size.0, self.size.1))
    }

    fn send(&self, d: &Desktop, (x, y, w, h): Px) -> Res<()> {
        let (tw, th) = (self.size.0 as u16, self.size.1 as u16);
        d.conn.shm_put_image(self.win, self.gc, tw, th, x as u16, y as u16, w as u16, h as u16, x as i16, y as i16, 32, ImageFormat::Z_PIXMAP.into(), false, self.seg, 0)?;
        Ok(())
    }

    pub fn paint(&mut self, d: &Desktop, items: Vec<Item>, scale: f64, pics: &mut Pictures) -> Res<()> {
        // shortcut: the X server may still be reading the last frame, fine at 30 fps, wait for its reply if tearing shows
        for area in self.canvas.paint(items, scale, pics)? {
            self.send(d, area)?;
        }
        Ok(())
    }

    pub fn close(self, d: &Desktop) {
        let _ = d.conn.shm_detach(self.seg);
        let _ = d.conn.free_gc(self.gc);
        let _ = d.conn.destroy_window(self.win);
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.canvas.surface.finish();
        unsafe { libc::shmdt(self.memory) };
    }
}

/// Text drawn once as a stencil and reused while it moves, changes color or glows.
#[derive(Default)]
struct Words {
    all: std::collections::HashMap<(String, u64, bool, u8, i32, i32), (ImageSurface, f64, u32)>,
    turn: u32,
}

impl Words {
    /// The stencil, the margin around it and the width of the text. `blur` in pixels.
    fn get(&mut self, text: &str, size: f64, bold: bool, align: u8, width: i32, blur: i32) -> Result<(ImageSurface, f64, f64), cairo::Error> {
        let pad = blur * 3 + 2;
        let key = (text.to_string(), size.to_bits(), bold, align, width, blur);
        if let Some(k) = self.all.get_mut(&key) {
            k.2 = self.turn;
            return Ok((k.0.clone(), pad as f64, k.1));
        }
        let height = (size * 1.5).ceil() as i32;
        let mut s = ImageSurface::create(Format::A8, width.clamp(1, 8000) + 2 * pad, height + 2 * pad)?;
        let cr = Context::new(&s)?;
        let l = pangocairo::functions::create_layout(&cr);
        l.set_font_description(Some(&crate::ext::font(size, bold)));
        l.set_width(width * pango::SCALE);
        l.set_ellipsize(pango::EllipsizeMode::End);
        l.set_single_paragraph_mode(true);
        l.set_alignment([pango::Alignment::Left, pango::Alignment::Center, pango::Alignment::Right][align as usize % 3]);
        l.set_text(text);
        cr.move_to(pad as f64, pad as f64);
        pangocairo::functions::show_layout(&cr, &l);
        let wide = l.pixel_size().0 as f64;
        drop(cr);
        if blur > 0 {
            let (w, h, stride) = (s.width() as usize, s.height() as usize, s.stride() as usize);
            if let Ok(mut px) = s.data() {
                soften(&mut px, w, h, stride, blur as usize);
            }
            s.mark_dirty();
        }
        self.all.insert(key, (s.clone(), wide, self.turn));
        Ok((s, pad as f64, wide))
    }

    /// Forgets words that have been off the screen for a while.
    fn tidy(&mut self) {
        self.turn += 1;
        if self.all.len() > 200 {
            let old = self.turn.saturating_sub(40);
            self.all.retain(|_, v| v.2 >= old);
        }
    }
}

/// Two running averages each way, close to a real blur.
fn soften(px: &mut [u8], w: usize, h: usize, stride: usize, r: usize) {
    let mut line = vec![0u8; w.max(h)];
    let mut pass = |start: usize, step: usize, n: usize, px: &mut [u8]| {
        for i in 0..n {
            line[i] = px[start + i * step];
        }
        let mut sum: u32 = line[..=r.min(n - 1)].iter().map(|&v| v as u32).sum();
        for i in 0..n {
            px[start + i * step] = (sum / (2 * r as u32 + 1)) as u8;
            sum += line.get(i + r + 1).filter(|_| i + r + 1 < n).copied().unwrap_or(0) as u32;
            sum -= if i >= r { line[i - r] as u32 } else { 0 };
        }
    };
    for _ in 0..2 {
        (0..h).for_each(|y| pass(y * stride, 1, w, px));
        (0..w).for_each(|x| pass(x, stride, h, px));
    }
}

pub fn round(cr: &Context, Rect { x, y, w, h }: Rect, radius: f64) {
    let q = radius.clamp(0.0, w.min(h).max(0.0) / 2.0);
    let turn = std::f64::consts::FRAC_PI_2;
    cr.new_path();
    cr.arc(x + w - q, y + q, q, -turn, 0.0);
    cr.arc(x + w - q, y + h - q, q, 0.0, turn);
    cr.arc(x + q, y + h - q, q, turn, 2.0 * turn);
    cr.arc(x + q, y + q, q, 2.0 * turn, 3.0 * turn);
    cr.close_path();
}

fn draw(cr: &Context, it: &Item, scale: f64, pics: &mut Pictures, words: &mut Words) -> Result<(), cairo::Error> {
    let [r, g, b, a] = it.color;
    let Rect { x, y, w, h } = it.at;
    cr.save()?;
    match &it.what {
        What::Box { radius } => {
            round(cr, it.at, *radius);
            cr.set_source_rgba(r, g, b, a);
            cr.fill()?;
        }
        What::Icon(name) => {
            // drawn on a 24 by 24 grid
            cr.translate(x, y);
            cr.scale(w / 24.0, h / 24.0);
            cr.set_source_rgba(r, g, b, a);
            cr.new_path();
            let shape = |points: &[(f64, f64)]| {
                points.iter().enumerate().for_each(|(i, p)| if i == 0 { cr.move_to(p.0, p.1) } else { cr.line_to(p.0, p.1) });
                cr.close_path();
            };
            match *name {
                "play" => shape(&[(7.0, 4.0), (20.0, 12.0), (7.0, 20.0)]),
                "pause" => {
                    cr.rectangle(6.0, 4.0, 4.0, 16.0);
                    cr.rectangle(14.0, 4.0, 4.0, 16.0);
                }
                "next" => {
                    shape(&[(5.0, 5.0), (15.5, 12.0), (5.0, 19.0)]);
                    cr.rectangle(16.5, 5.0, 2.5, 14.0);
                }
                "previous" => {
                    shape(&[(19.0, 5.0), (8.5, 12.0), (19.0, 19.0)]);
                    cr.rectangle(5.0, 5.0, 2.5, 14.0);
                }
                _ => {
                    let lines: &[[(f64, f64); 3]] = if *name == "expand" {
                        &[[(4.0, 9.0), (4.0, 4.0), (9.0, 4.0)], [(15.0, 4.0), (20.0, 4.0), (20.0, 9.0)], [(20.0, 15.0), (20.0, 20.0), (15.0, 20.0)], [(9.0, 20.0), (4.0, 20.0), (4.0, 15.0)]]
                    } else {
                        &[[(5.0, 5.0), (12.0, 12.0), (19.0, 19.0)], [(19.0, 5.0), (12.0, 12.0), (5.0, 19.0)]]
                    };
                    for l in lines {
                        cr.move_to(l[0].0, l[0].1);
                        l[1..].iter().for_each(|p| cr.line_to(p.0, p.1));
                    }
                    cr.set_line_width(2.2);
                    cr.stroke()?;
                }
            }
            cr.fill()?;
        }
        What::Text { text, size, bold, align, fill, fill_color, soft, blur, glow, zoom } => {
            let mut stamp = |blur: f64| words.get(text, size * scale, *bold, *align, (w * scale).ceil() as i32, (blur * scale).round() as i32);
            // from here on in screen pixels, around the left middle
            let plain = *zoom == 1.0 && *glow <= 0.0 && (*fill <= 0.0 || *fill >= 1.0);
            cr.identity_matrix();
            if plain {
                // on whole pixels, which copies many times faster than between them
                cr.translate((x * scale).round(), (y * scale).round());
            } else {
                cr.translate(x * scale, (y + h / 2.0) * scale);
                cr.scale(*zoom, *zoom);
                cr.translate(0.0, -h / 2.0 * scale);
            }
            if *glow > 0.0 {
                let (s, pad, _) = stamp(size * 0.22)?;
                let [r, g, b, a] = *fill_color;
                cr.set_source_rgba(r, g, b, a * glow);
                cr.mask_surface(&s, -pad, -pad)?;
            }
            let (s, pad, wide) = stamp(*blur)?;
            if *fill <= 0.0 {
                cr.set_source_rgba(r, g, b, a);
            } else if *fill >= 1.0 {
                let [r, g, b, a] = *fill_color;
                cr.set_source_rgba(r, g, b, a);
            } else {
                let edge = soft.max(0.5) * scale;
                let at = -edge + (wide + 2.0 * edge) * fill;
                let fade = cairo::LinearGradient::new(at - edge, 0.0, at + edge, 0.0);
                let [r2, g2, b2, a2] = *fill_color;
                fade.add_color_stop_rgba(0.0, r2, g2, b2, a2);
                fade.add_color_stop_rgba(1.0, r, g, b, a);
                cr.set_source(&fade)?;
            }
            cr.mask_surface(&s, -pad, -pad)?;
        }
        What::Picture { id, frame, radius, shade, .. } => {
            // drawn in screen pixels, so a scaled frame is copied and not scaled again
            let (px, py) = ((x * scale).round(), (y * scale).round());
            cr.identity_matrix();
            cr.translate(px, py);
            pics.draw(cr, *id, *frame, (w * scale).round() as i32, (h * scale).round() as i32, a, *shade, radius * scale)?;
        }
    }
    cr.restore()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_spreads_without_adding() {
        let (w, h) = (21, 9);
        let mut px = vec![0u8; 24 * h];
        px[4 * 24 + 10] = 250;
        soften(&mut px, w, h, 24, 1);
        assert!(px[4 * 24 + 10] < 250 && px[4 * 24 + 9] > 0 && px[4 * 24 + 9] == px[4 * 24 + 11] && px[4 * 24 + 7] == 0);
        assert!(px.iter().map(|&v| v as u32).sum::<u32>() <= 250);
    }

    #[test]
    fn a_player_makes_room_only_when_needed() {
        let big = (0, 1080, 3440, 1440);
        assert_eq!(make_room((984, 1402, 1891, 903), 468, true, big), None);
        let small = (730, 0, 1920, 1080);
        assert_eq!(make_room((730, 78, 1920, 1002), 468, true, small), Some((730, 78, 1452, 1002)));
        assert_eq!(make_room((730, 78, 1920, 1002), 468, false, small), Some((1198, 78, 1452, 1002)));
        assert_eq!(make_room((1750, 78, 900, 800), 468, true, small), Some((1382, 78, 800, 800)));
    }

    #[test]
    fn windows_in_front_are_noticed() {
        let panel = (2181, 148, 460, 836);
        assert!(overlaps((730, 46, 1920, 1034), panel) && covers((730, 46, 1920, 1034), panel));
        assert!(overlaps((2500, 900, 300, 300), panel) && !covers((2500, 900, 300, 300), panel));
        assert!(!overlaps((0, 1080, 3440, 1440), panel) && !overlaps((730, 46, 1451, 1034), panel));
    }
}
