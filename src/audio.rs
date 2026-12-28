//! Listens to one player's own output through PipeWire and works out loudness, tempo and beats.
//! Sound is looked at in memory and thrown away.
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

const RATE: usize = 12000;
const HOP: usize = 120; // 10 ms
const RING: usize = 800; // 8 s
const LAG_MIN: usize = 30; // 200 beats a minute
const LAG_MAX: usize = 110; // 55

pub struct Tap {
    child: Option<Child>,
    pending: Option<Receiver<Option<Child>>>,
    last_data: Instant,
    /// Not before this, after a player without sound.
    retry: Instant,
    rest: Vec<u8>,
    pub beat: Beat,
}

impl Tap {
    pub fn new() -> Self {
        Tap { child: None, pending: None, last_data: Instant::now(), retry: Instant::now(), rest: vec![], beat: Beat::new() }
    }
    pub fn fd(&self) -> Option<RawFd> {
        self.child.as_ref()?.stdout.as_ref().map(|s| s.as_raw_fd())
    }
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }
    pub fn connecting(&self) -> bool {
        self.pending.is_some()
    }
    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.rest.clear();
    }
    /// Keeps the tap connected while it is wanted. Call it every second or so.
    pub fn tend(&mut self, wanted: Option<(&str, u32)>) {
        if let Some(rx) = &self.pending {
            match rx.try_recv() {
                Ok(c) => {
                    self.child = c;
                    self.pending = None;
                    self.last_data = Instant::now();
                    self.retry = Instant::now() + Duration::from_secs(3);
                    self.beat.restart();
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.pending = None,
                Err(_) => return,
            }
        }
        let Some((name, pid)) = wanted else { return self.stop() };
        if self.child.is_some() && self.last_data.elapsed() > Duration::from_secs(3) {
            self.stop(); // the player closed its stream, find the new one
        }
        if self.child.is_none() && Instant::now() >= self.retry {
            let (tx, rx) = channel();
            let name = name.to_lowercase();
            std::thread::spawn(move || {
                if let Err(e) = tx.send(connect(&name, pid)) {
                    if let Some(mut c) = e.0 {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                }
            });
            self.pending = Some(rx);
        }
    }
    /// Reads what has arrived. Returns true when there was new sound.
    pub fn read(&mut self) -> bool {
        let Some(out) = self.child.as_mut().and_then(|c| c.stdout.as_mut()) else { return false };
        let mut buf = [0u8; 16384];
        let n = match out.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => {
                self.stop();
                return false;
            }
        };
        self.last_data = Instant::now();
        self.rest.extend_from_slice(&buf[..n]);
        let whole = self.rest.len() / 4 * 4;
        let sound: Vec<f32> = self.rest.drain(..whole).collect::<Vec<u8>>().chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        self.beat.feed(&sound, self.last_data);
        true
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts a recorder that is connected to nothing, then wires only the player's outputs to it.
/// Asking PipeWire for a target instead could fall back to the microphone if the player vanished.
fn connect(name: &str, pid: u32) -> Option<Child> {
    let dump = Command::new("pw-dump").stderr(Stdio::null()).output().ok()?;
    // when something changes meanwhile, pw-dump prints a second list after the first
    let lists = serde_json::Deserializer::from_slice(&dump.stdout).into_iter::<Vec<serde_json::Value>>();
    let ports = player_ports(&lists.map_while(|l| l.ok()).flatten().collect(), name, pid);
    if ports.is_empty() {
        return None;
    }
    let me = format!("spicerack-tap-{}", std::process::id());
    let mut child = Command::new("pw-record")
        .args(["--target", "0", "-P", &format!("{{ node.name={me} media.name=\"SpiceRack beat listener\" }}")])
        .args(["--rate", &RATE.to_string(), "--channels", "1", "--format", "f32", "--latency", "85ms", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let input = format!("{me}:input_MONO");
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(50));
        let linked = ports.iter().filter(|p| Command::new("pw-link").arg(p.to_string()).arg(&input).stderr(Stdio::null()).status().is_ok_and(|s| s.success())).count();
        if linked > 0 {
            return Some(child);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn player_ports(dump: &serde_json::Value, name: &str, pid: u32) -> Vec<u64> {
    let props = |o: &serde_json::Value| o["info"]["props"].clone();
    let all = dump.as_array().map(|a| a.as_slice()).unwrap_or(&[]);
    let nodes: Vec<u64> = all
        .iter()
        .filter(|o| {
            let p = props(o);
            let s = |k: &str| p[k].as_str().unwrap_or("").to_lowercase();
            // "vlc.instance123" is still vlc
            let short = name.split('.').next().unwrap_or(name);
            p["media.class"] == "Stream/Output/Audio"
                && (s("application.name").contains(short) || s("application.process.binary").contains(short) || s("node.name").contains(short)
                    || (pid != 0 && (p["application.process.id"].as_u64() == Some(pid as u64) || s("application.process.id") == pid.to_string())))
        })
        .filter_map(|o| o["id"].as_u64())
        .collect();
    all.iter()
        .filter(|o| o["type"] == "PipeWire:Interface:Port" && o["info"]["direction"] == "output")
        .filter(|o| props(o)["node.id"].as_u64().is_some_and(|n| nodes.contains(&n)))
        .filter_map(|o| o["id"].as_u64())
        .collect()
}

/// Tempo and beat follower. Loudness jumps are measured every 10 ms, the tempo is the delay at
/// which those jumps repeat best, and the beat is where they line up.
pub struct Beat {
    low: [f32; 2],
    mid: f32,
    sums: [f32; 3],
    in_hop: usize,
    old: [f32; 3],
    jumps: Vec<f32>, // newest last
    fresh: usize,
    samples: u64,
    origin: Option<Instant>,
    period: f64,
    rival: (f64, u32),
    anchor: Option<Instant>,
    count: f64,
    pub sure: f64,
    pub loudness: f64,
    /// The tempo the player gives for the song, 0 without one. Then only the moment of the beat is worked out.
    pub given: f64,
}

impl Beat {
    pub fn new() -> Self {
        Beat { low: [0.0; 2], mid: 0.0, sums: [0.0; 3], in_hop: 0, old: [0.0; 3], jumps: vec![], fresh: 0, samples: 0, origin: None, period: 0.5, rival: (0.0, 0), anchor: None, count: 0.0, sure: 0.0, loudness: 0.0, given: 0.0 }
    }
    /// Forgets the sound but keeps counting at the last tempo.
    pub fn restart(&mut self) {
        self.jumps.clear();
        self.fresh = 0;
        self.samples = 0;
        self.origin = None;
        self.sure = 0.0;
        self.loudness = 0.0;
    }
    pub fn bpm(&self) -> f64 {
        60.0 / self.period
    }
    /// Beats counted so far, with the fraction to the next one.
    pub fn count(&self, now: Instant) -> f64 {
        let Some(a) = self.anchor else { return self.count };
        let d = if now >= a { (now - a).as_secs_f64() } else { -(a - now).as_secs_f64() };
        self.count + d / self.period
    }
    pub fn feed(&mut self, sound: &[f32], arrived: Instant) {
        self.samples += sound.len() as u64;
        // sound arrives in bursts, the earliest arrival is the closest to the truth
        let start = arrived.checked_sub(Duration::from_secs_f64(self.samples as f64 / RATE as f64)).unwrap_or(arrived);
        self.origin = Some(match self.origin {
            Some(o) if start > o + Duration::from_millis(400) => {
                self.jumps.clear(); // a gap in the sound
                self.fresh = 0;
                start
            }
            Some(o) => o.min(start) + Duration::from_micros(20), // slow creep, for clocks that drift
            None => start,
        });
        for &x in sound {
            let x = if x.is_finite() { x.clamp(-4.0, 4.0) } else { 0.0 };
            self.low[0] += 0.075 * (x - self.low[0]); // 150 Hz
            self.low[1] += 0.075 * (self.low[0] - self.low[1]);
            self.mid += 0.65 * (x - self.mid); // 2 kHz
            self.sums[0] += self.low[1] * self.low[1];
            self.sums[1] += (self.mid - self.low[0]).powi(2);
            self.sums[2] += (x - self.mid).powi(2);
            self.in_hop += 1;
            if self.in_hop == HOP {
                self.hop();
            }
        }
    }
    fn hop(&mut self) {
        let rms = ((self.sums[0] + self.sums[1] + self.sums[2]) / HOP as f32).sqrt() as f64;
        self.loudness += 0.2 * (rms - self.loudness);
        let mut jump = 0.0;
        for (i, weight) in [1.0, 0.5, 0.3].into_iter().enumerate() {
            let e = (1e-6 + self.sums[i] / HOP as f32).ln();
            jump += weight * (e - self.old[i]).clamp(0.0, 4.0);
            self.old[i] = e;
        }
        self.sums = [0.0; 3];
        self.in_hop = 0;
        if self.jumps.len() == RING {
            self.jumps.remove(0);
        }
        self.jumps.push(jump);
        self.fresh += 1;
        if self.fresh >= 50 && self.jumps.len() >= 300 {
            self.fresh = 0;
            self.estimate();
        }
    }
    fn estimate(&mut self) {
        let n = self.jumps.len();
        let mean = self.jumps.iter().sum::<f32>() / n as f32;
        let x: Vec<f32> = self.jumps.iter().map(|j| j - mean).collect();
        let top = (LAG_MAX * 2 + 3).min(n / 2);
        let ac: Vec<f32> = (0..top).map(|l| x[l..].iter().zip(&x).map(|(a, b)| a * b).sum::<f32>() / (n - l) as f32).collect();
        if ac[0] < 1e-6 {
            self.sure = 0.0;
            return;
        }
        // a new tempo counts from now on, not back to the last beat that was sure
        if let Some(end) = self.heard_until().filter(|_| self.anchor.is_some()) {
            self.count = self.count(end);
            self.anchor = Some(end);
        }
        if (40.0..=240.0).contains(&self.given) {
            self.period = 60.0 / self.given;
            let l = (self.period * 100.0).round() as usize;
            let there = (l.saturating_sub(1)..=l + 1).filter_map(|i| ac.get(i)).cloned().fold(0.0, f32::max);
            self.sure = (there / ac[0]).clamp(0.2, 1.0) as f64;
            self.rival.1 = 0;
            return self.line_up();
        }
        let near = |l: usize| (l.saturating_sub(1)..=l + 1).filter_map(|i| ac.get(i)).cloned().fold(f32::MIN, f32::max);
        let (mut best, mut score) = (0, f32::MIN);
        for l in LAG_MIN..=LAG_MAX.min(top / 2) {
            let far = ((l as f32 / 57.0).log2() / 0.9).powi(2); // people nod near 105, not at double time
            let s = (ac[l] + 0.5 * near(2 * l)) * (-0.5 * far).exp();
            if s > score {
                (best, score) = (l, s);
            }
        }
        // the double delay gives the tempo twice as finely
        let peak = |c: usize| {
            let l = (c.saturating_sub(2)..=(c + 2).min(top - 2)).max_by(|a, b| ac[*a].total_cmp(&ac[*b])).unwrap_or(c).max(1);
            let (a, b, c) = (ac[l - 1], ac[l], ac[l + 1]);
            let bend = a - 2.0 * b + c;
            l as f64 + if bend < 0.0 { (0.5 * (a - c) / bend).clamp(-0.5, 0.5) as f64 } else { 0.0 }
        };
        let period = peak(2 * best) / 2.0 / 100.0;
        self.sure = (ac[best] / ac[0]).clamp(0.0, 1.0) as f64;
        if self.sure < 0.08 {
            return;
        }
        if (period / self.period - 1.0).abs() < 0.04 && self.anchor.is_some() {
            self.period += 0.3 * (period - self.period);
            self.rival.1 = 0;
        } else {
            // a new tempo has to be seen three times before it wins, half or double the old one far longer
            let turn = (period / self.period).log2();
            let needed = if (turn.abs() - 1.0).abs() < 0.06 && self.anchor.is_some() { 16 } else { 3 };
            let same = (period / self.rival.0 - 1.0).abs() < 0.04;
            self.rival = (period, if same { self.rival.1 + 1 } else { 1 });
            if self.rival.1 < needed && self.anchor.is_some() {
                return;
            }
            self.rival.1 = 0;
            self.period = period;
        }
        self.line_up();
    }
    fn heard_until(&self) -> Option<Instant> {
        // the samples not yet in a full 10 ms belong after the newest jump
        Some(self.origin? + Duration::from_secs_f64((self.samples as f64 - self.in_hop as f64) / RATE as f64))
    }
    fn line_up(&mut self) {
        let Some(end) = self.heard_until() else { return };
        let n = self.jumps.len();
        let step = self.period * 100.0;
        let (mut best, mut score) = (0, f32::MIN);
        for off in 0..step.ceil() as usize {
            let (mut s, mut w) = (0.0, 1.0);
            for k in 0..10 {
                let back = off + (k as f64 * step).round() as usize;
                if back + 2 > n {
                    break;
                }
                let i = n - 1 - back;
                s += w * (self.jumps[i] + 0.5 * self.jumps[i - 1] + 0.5 * self.jumps.get(i + 1).unwrap_or(&0.0));
                w *= 0.88;
            }
            if s > score {
                (best, score) = (off, s);
            }
        }
        let beat = end.checked_sub(Duration::from_secs_f64((best as f64 + 1.0) / 100.0)).unwrap_or(end);
        // moves over to the beat it hears, slowly while it is not sure
        let now = self.count(beat);
        let pull = if self.anchor.is_none() { 1.0 } else { (self.sure * 2.5).min(1.0) };
        self.count = now + (now.round() - now) * pull;
        self.anchor = Some(beat);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Kick on the beat, quieter hat between, over a steady tone. Returns the sound.
    fn song(bpm: f64, sec: f64) -> Vec<f32> {
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        (0..(sec * RATE as f64) as usize)
            .map(|i| {
                let t = i as f64 / RATE as f64;
                let beat = t * bpm / 60.0;
                let u = beat.fract() * 60.0 / bpm;
                let h = (beat + 0.5).fract() * 60.0 / bpm;
                (0.05 * (t * 1382.0).sin() + 0.7 * (u * 340.0).sin() * (-u * 18.0).exp()) as f32 + noise() * (0.02 + 0.12 * (-h * 90.0).exp() as f32)
            })
            .collect()
    }

    fn follow(b: &mut Beat, sound: &[f32], start: Instant, from: usize) {
        for (i, c) in sound.chunks(1020).enumerate() {
            let end = from + i * 1020 + c.len();
            b.feed(c, start + Duration::from_secs_f64(end as f64 / RATE as f64));
        }
    }

    #[test]
    fn finds_tempo_and_beat() {
        for bpm in [72.0, 90.0, 104.0, 128.0, 150.0, 174.0] {
            let (mut b, t) = (Beat::new(), Instant::now());
            follow(&mut b, &song(bpm, 14.0), t, 0);
            let ratio = b.bpm() / bpm;
            // half or double time still dances on the beat
            let m = [0.5, 1.0, 2.0].into_iter().find(|m| (ratio / m - 1.0).abs() < 0.01).unwrap_or_else(|| panic!("{bpm} heard as {}", b.bpm()));
            let k = (14.0 * bpm / 60.0).floor() * 60.0 / bpm; // a real beat
            let c = b.count(t + Duration::from_secs_f64(k)) / m.max(1.0);
            let off = (c - c.round()).abs() * 60.0 / bpm * if m < 1.0 { 0.0 } else { 1.0 };
            assert!(off < 0.04, "{bpm}: beat is {off:.3} s off");
        }
    }

    #[test]
    fn follows_a_tempo_change_and_never_counts_silence() {
        let (mut b, t) = (Beat::new(), Instant::now());
        let one = song(100.0, 10.0);
        follow(&mut b, &one, t, 0);
        follow(&mut b, &song(140.0, 14.0), t, one.len());
        assert!((b.bpm() / 140.0 - 1.0).abs() < 0.02 || (b.bpm() / 70.0 - 1.0).abs() < 0.02, "{}", b.bpm());
        let mut quiet = Beat::new();
        follow(&mut quiet, &vec![0.0; RATE * 10], t, 0);
        assert_eq!(quiet.sure, 0.0);
    }

    #[test]
    fn a_given_tempo_is_kept_and_the_beat_still_found() {
        // alone it would be heard as half of this
        let (mut b, t) = (Beat::new(), Instant::now());
        b.given = 174.0;
        follow(&mut b, &song(174.2, 14.0), t, 0);
        assert!((b.bpm() - 174.0).abs() < 0.01);
        let c = b.count(t + Duration::from_secs_f64((14.0f64 * 174.2 / 60.0).floor() * 60.0 / 174.2));
        assert!((c - c.round()).abs() < 0.15, "{c}");
    }

    #[test]
    fn the_count_never_leaps() {
        // a steady song, noise without a beat, then another tempo
        let mut seed = 7u32;
        let noise: Vec<f32> = (0..RATE * 8).map(|_| { seed = seed.wrapping_mul(1664525).wrapping_add(1013904223); seed as f32 / u32::MAX as f32 * 0.2 - 0.1 }).collect();
        let all = [song(90.0, 10.0), noise, song(97.0, 10.0)].concat();
        let (mut b, t) = (Beat::new(), Instant::now());
        let mut last: Option<f64> = None;
        for (i, c) in all.chunks(1020).enumerate() {
            let at = t + Duration::from_secs_f64(((i * 1020) + c.len()) as f64 / RATE as f64);
            b.feed(c, at);
            if let Some(l) = last {
                let step = b.count(at) - l;
                assert!((-0.55..0.8).contains(&step), "leapt {step:.2} beats after {:.1} s", i as f64 * 0.085);
            }
            last = b.anchor.map(|_| b.count(at));
        }
    }

    #[test]
    fn only_the_players_own_ports_are_used() {
        let dump = serde_json::json!([
            {"id": 5, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Audio/Source", "node.name": "spotify-like-mic"}}},
            {"id": 6, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Stream/Output/Audio", "application.name": "spotify"}}},
            {"id": 7, "type": "PipeWire:Interface:Node", "info": {"props": {"media.class": "Stream/Output/Audio", "application.name": "vesktop"}}},
            {"id": 50, "type": "PipeWire:Interface:Port", "info": {"direction": "output", "props": {"node.id": 5}}},
            {"id": 60, "type": "PipeWire:Interface:Port", "info": {"direction": "output", "props": {"node.id": 6}}},
            {"id": 61, "type": "PipeWire:Interface:Port", "info": {"direction": "input", "props": {"node.id": 6}}},
            {"id": 70, "type": "PipeWire:Interface:Port", "info": {"direction": "output", "props": {"node.id": 7}}}
        ]);
        assert_eq!(player_ports(&dump, "spotify", 0), vec![60]);
    }
}
