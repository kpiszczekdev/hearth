//! Voice engine: microphone → resample to 48 kHz mono → voice activity detection →
//! Opus → sealed UDP packets, and UDP → per-speaker Opus decoders → jitter buffer →
//! mixer → speakers. Three plain threads, no extra processes.

use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use hearth_proto::voice::{self, Cipher};
use hearth_proto::{FRAME_SAMPLES, SAMPLE_RATE, VoiceAuth};

/// Start playing a speaker once 60 ms are buffered; never hold more than 300 ms.
const JITTER_START: usize = FRAME_SAMPLES * 3;
const JITTER_MAX: usize = FRAME_SAMPLES * 15;
const VAD_HANGOVER_FRAMES: u32 = 15; // 300 ms
const KEEPALIVE: Duration = Duration::from_secs(5);
const SPEAKING_WINDOW: Duration = Duration::from_millis(250);

fn f32_atomic(v: f32) -> AtomicU32 {
    AtomicU32::new(v.to_bits())
}
fn load_f32(a: &AtomicU32) -> f32 {
    f32::from_bits(a.load(Ordering::Relaxed))
}
pub fn store_f32(a: &AtomicU32, v: f32) {
    a.store(v.to_bits(), Ordering::Relaxed)
}

pub struct VoiceShared {
    pub muted: AtomicBool,
    pub deafened: AtomicBool,
    pub vad_db: AtomicU32,
    pub out_volume: AtomicU32,
    pub level_db: AtomicU32,
    pub self_speaking: AtomicBool,
    speakers: Mutex<HashMap<u32, Instant>>,
    pub problem: Mutex<Option<String>>,
}

impl VoiceShared {
    pub fn level_db(&self) -> f32 {
        load_f32(&self.level_db)
    }

    pub fn is_speaking(&self, user: i64) -> bool {
        self.speakers
            .lock()
            .unwrap()
            .get(&(user as u32))
            .is_some_and(|t| t.elapsed() < SPEAKING_WINDOW)
    }

    fn report(&self, msg: String) {
        *self.problem.lock().unwrap() = Some(msg);
    }
}

pub struct VoiceEngine {
    pub shared: Arc<VoiceShared>,
    mixer: Arc<Mutex<Mixer>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

pub struct VoiceOptions {
    pub input: Option<String>,
    pub output: Option<String>,
    pub vad_db: f32,
    pub volume: f32,
    pub muted: bool,
    pub deafened: bool,
    /// Playback gain per user id; a user missing here plays at 1.0.
    pub gains: HashMap<i64, f32>,
}

impl VoiceEngine {
    /// Sets how loud one person plays for us: 0.0 silences them, 1.0 is as sent.
    pub fn set_gain(&self, user: i64, gain: f32) {
        self.mixer.lock().unwrap().set_gain(user as u32, gain);
    }

    pub fn start(server: SocketAddr, auth: &VoiceAuth, opts: VoiceOptions) -> Result<Self> {
        let key: [u8; 32] = hex::decode(&auth.key)
            .ok()
            .and_then(|k| k.try_into().ok())
            .ok_or_else(|| anyhow!("server sent an invalid voice key"))?;
        let bind: SocketAddr = if server.is_ipv6() {
            "[::]:0".parse()?
        } else {
            "0.0.0.0:0".parse()?
        };
        let sock = UdpSocket::bind(bind).context("opening a UDP socket for voice")?;
        sock.connect(server).context("connecting voice")?;
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        let recv_sock = sock.try_clone()?;

        let shared = Arc::new(VoiceShared {
            muted: AtomicBool::new(opts.muted),
            deafened: AtomicBool::new(opts.deafened),
            vad_db: f32_atomic(opts.vad_db),
            out_volume: f32_atomic(opts.volume),
            level_db: f32_atomic(-100.0),
            self_speaking: AtomicBool::new(false),
            speakers: Mutex::new(HashMap::new()),
            problem: Mutex::new(None),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        for (user, gain) in &opts.gains {
            mixer.lock().unwrap().set_gain(*user as u32, *gain);
        }
        let (mic_tx, mic_rx) = std::sync::mpsc::sync_channel::<(u32, Vec<f32>)>(64);

        let mut threads = Vec::new();
        {
            let (shared, stop, mixer) = (shared.clone(), stop.clone(), mixer.clone());
            let (input, output) = (opts.input, opts.output);
            threads.push(
                std::thread::Builder::new()
                    .name("hearth-audio".into())
                    .spawn(move || audio_thread(input, output, mic_tx, mixer, shared, stop))?,
            );
        }
        {
            let (shared, stop) = (shared.clone(), stop.clone());
            let cipher = Cipher::new(&key);
            let session = auth.session;
            threads.push(
                std::thread::Builder::new()
                    .name("hearth-send".into())
                    .spawn(move || send_thread(sock, cipher, session, mic_rx, shared, stop))?,
            );
        }
        {
            let (shared, stop, mixer) = (shared.clone(), stop.clone(), mixer.clone());
            let cipher = Cipher::new(&key);
            threads.push(
                std::thread::Builder::new()
                    .name("hearth-recv".into())
                    .spawn(move || recv_thread(recv_sock, cipher, mixer, shared, stop))?,
            );
        }
        Ok(Self {
            shared,
            mixer,
            stop,
            threads,
        })
    }
}

pub fn list_devices() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let names = |it: Option<Vec<cpal::Device>>| -> Vec<String> {
        it.unwrap_or_default()
            .iter()
            .filter_map(|d| d.name().ok())
            .collect()
    };
    (
        names(host.input_devices().ok().map(|i| i.collect())),
        names(host.output_devices().ok().map(|i| i.collect())),
    )
}

/// Linear resampler: good enough for speech, cheap, and streaming.
struct Resampler {
    step: f64,
    t: f64,
    prev: f32,
    primed: bool,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self {
            step: from as f64 / to as f64,
            t: 0.0,
            prev: 0.0,
            primed: false,
        }
    }

    fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        for &x in input {
            if !self.primed {
                self.prev = x;
                self.primed = true;
                continue;
            }
            while self.t < 1.0 {
                out.push(self.prev + (x - self.prev) * self.t as f32);
                self.t += self.step;
            }
            self.t -= 1.0;
            self.prev = x;
        }
    }
}

struct Track {
    buf: VecDeque<f32>,
    playing: bool,
    gain: f32,
}

#[derive(Default)]
struct Mixer {
    tracks: HashMap<u32, Track>,
    gains: HashMap<u32, f32>,
}

impl Mixer {
    fn set_gain(&mut self, speaker: u32, gain: f32) {
        let gain = gain.clamp(0.0, 2.0);
        self.gains.insert(speaker, gain);
        if let Some(t) = self.tracks.get_mut(&speaker) {
            t.gain = gain;
        }
    }

    fn push(&mut self, speaker: u32, pcm: &[f32]) {
        let gain = self.gains.get(&speaker).copied().unwrap_or(1.0);
        let t = self.tracks.entry(speaker).or_insert_with(|| Track {
            buf: VecDeque::new(),
            playing: false,
            gain,
        });
        t.buf.extend(pcm);
        if t.buf.len() > JITTER_MAX {
            let excess = t.buf.len() - JITTER_START;
            t.buf.drain(..excess);
        }
        if !t.playing && t.buf.len() >= JITTER_START {
            t.playing = true;
        }
    }

    fn next_sample(&mut self) -> f32 {
        let mut sum = 0.0;
        for t in self.tracks.values_mut().filter(|t| t.playing) {
            match t.buf.pop_front() {
                Some(s) => sum += s * t.gain,
                None => t.playing = false, // underrun: rebuffer
            }
        }
        sum
    }
}

/// Pulls 48 kHz samples from the mixer and produces device-rate samples.
struct Upsampler {
    step: f64,
    pos: f64,
    prev: f32,
    cur: f32,
}

impl Upsampler {
    fn next(&mut self, mixer: &mut Mixer) -> f32 {
        self.pos += self.step;
        while self.pos >= 1.0 {
            self.pos -= 1.0;
            self.prev = self.cur;
            self.cur = mixer.next_sample();
        }
        self.prev + (self.cur - self.prev) * self.pos as f32
    }
}

fn find_device(input: bool, name: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(name) = name {
        let devices: Vec<cpal::Device> = if input {
            host.input_devices()
                .map(|i| i.collect())
                .unwrap_or_default()
        } else {
            host.output_devices()
                .map(|i| i.collect())
                .unwrap_or_default()
        };
        if let Some(d) = devices
            .into_iter()
            .find(|d| d.name().ok().as_deref() == Some(name))
        {
            return Some(d);
        }
    }
    if input {
        host.default_input_device()
    } else {
        host.default_output_device()
    }
}

fn build_input(
    name: Option<&str>,
    tx: SyncSender<(u32, Vec<f32>)>,
    shared: Arc<VoiceShared>,
) -> Result<cpal::Stream> {
    let dev = find_device(true, name).ok_or_else(|| anyhow!("No microphone found."))?;
    let cfg = dev.default_input_config()?;
    let channels = cfg.channels() as usize;
    let rate = cfg.sample_rate().0;
    let err_shared = shared.clone();
    let on_err = move |e: cpal::StreamError| err_shared.report(format!("Microphone error: {e}"));
    let deliver = move |mono: Vec<f32>| match tx.try_send((rate, mono)) {
        Ok(()) | Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {}
    };
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_input_stream(
            &cfg.config(),
            move |data: &[f32], _| {
                deliver(
                    data.chunks(channels)
                        .map(|c| c.iter().sum::<f32>() / channels as f32)
                        .collect(),
                )
            },
            on_err,
            None,
        )?,
        cpal::SampleFormat::I16 => dev.build_input_stream(
            &cfg.config(),
            move |data: &[i16], _| {
                deliver(
                    data.chunks(channels)
                        .map(|c| {
                            c.iter().map(|&s| s as f32 / 32768.0).sum::<f32>() / channels as f32
                        })
                        .collect(),
                )
            },
            on_err,
            None,
        )?,
        other => return Err(anyhow!("Unsupported microphone format {other:?}")),
    };
    stream.play()?;
    Ok(stream)
}

fn build_output(
    name: Option<&str>,
    mixer: Arc<Mutex<Mixer>>,
    shared: Arc<VoiceShared>,
) -> Result<cpal::Stream> {
    let dev =
        find_device(false, name).ok_or_else(|| anyhow!("No speakers or headphones found."))?;
    let cfg = dev.default_output_config()?;
    let channels = cfg.channels() as usize;
    let mut up = Upsampler {
        step: SAMPLE_RATE as f64 / cfg.sample_rate().0 as f64,
        pos: 0.0,
        prev: 0.0,
        cur: 0.0,
    };
    let err_shared = shared.clone();
    let on_err = move |e: cpal::StreamError| err_shared.report(format!("Audio output error: {e}"));
    // Fills an interleaved f32 buffer from the mixer.
    let mut fill = move |out: &mut [f32]| {
        let volume = load_f32(&shared.out_volume);
        let deaf = shared.deafened.load(Ordering::Relaxed);
        let mut mixer = mixer.lock().unwrap();
        for frame in out.chunks_mut(channels) {
            let s = up.next(&mut mixer);
            let s = if deaf {
                0.0
            } else {
                (s * volume).clamp(-1.0, 1.0)
            };
            frame.fill(s);
        }
    };
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::F32 => dev.build_output_stream(
            &cfg.config(),
            move |data: &mut [f32], _| fill(data),
            on_err,
            None,
        )?,
        cpal::SampleFormat::I16 => {
            let mut scratch = Vec::new();
            dev.build_output_stream(
                &cfg.config(),
                move |data: &mut [i16], _| {
                    scratch.resize(data.len(), 0.0);
                    fill(&mut scratch);
                    for (d, s) in data.iter_mut().zip(&scratch) {
                        *d = (s * 32767.0) as i16;
                    }
                },
                on_err,
                None,
            )?
        }
        other => return Err(anyhow!("Unsupported output format {other:?}")),
    };
    stream.play()?;
    Ok(stream)
}

/// cpal streams can't move between threads on every platform, so they live here.
fn audio_thread(
    input: Option<String>,
    output: Option<String>,
    mic_tx: SyncSender<(u32, Vec<f32>)>,
    mixer: Arc<Mutex<Mixer>>,
    shared: Arc<VoiceShared>,
    stop: Arc<AtomicBool>,
) {
    let _out = build_output(output.as_deref(), mixer, shared.clone())
        .map_err(|e| shared.report(format!("{e:#}")))
        .ok();
    let _inp = build_input(input.as_deref(), mic_tx, shared.clone())
        .map_err(|e| shared.report(format!("{e:#}")))
        .ok();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn send_thread(
    sock: UdpSocket,
    cipher: Cipher,
    session: u32,
    mic_rx: Receiver<(u32, Vec<f32>)>,
    shared: Arc<VoiceShared>,
    stop: Arc<AtomicBool>,
) {
    let mut encoder =
        match opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip) {
            Ok(e) => e,
            Err(e) => return shared.report(format!("Voice encoder failed: {e}")),
        };
    let _ = encoder.set_bitrate(opus::Bitrate::Bits(32_000));
    let mut counter: u64 = 0;
    let send = |payload: &[u8], counter: &mut u64| {
        *counter += 1;
        let _ = sock.send(&voice::seal_up(&cipher, session, *counter, payload));
    };
    send(&[], &mut counter); // tell the server where we are
    let mut last_sent = Instant::now();

    let mut resampler: Option<(u32, Resampler)> = None;
    let mut pending: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 4);
    let mut hang = 0u32;
    let mut packet = vec![0u8; 1275];

    while !stop.load(Ordering::Relaxed) {
        match mic_rx.recv_timeout(Duration::from_millis(100)) {
            Ok((rate, samples)) => {
                let r = match &mut resampler {
                    Some((r_rate, r)) if *r_rate == rate => r,
                    _ => {
                        &mut resampler
                            .insert((rate, Resampler::new(rate, SAMPLE_RATE)))
                            .1
                    }
                };
                r.process(&samples, &mut pending);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                // No microphone: keep the address registered so we can still listen.
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        let mut used = 0;
        while pending.len() - used >= FRAME_SAMPLES {
            let frame = &pending[used..used + FRAME_SAMPLES];
            used += FRAME_SAMPLES;
            let rms = (frame.iter().map(|s| s * s).sum::<f32>() / FRAME_SAMPLES as f32).sqrt();
            let db = 20.0 * rms.max(1e-9).log10();
            store_f32(&shared.level_db, db);
            let muted =
                shared.muted.load(Ordering::Relaxed) || shared.deafened.load(Ordering::Relaxed);
            if db > load_f32(&shared.vad_db) {
                hang = VAD_HANGOVER_FRAMES;
            } else {
                hang = hang.saturating_sub(1);
            }
            let speaking = hang > 0 && !muted;
            shared.self_speaking.store(speaking, Ordering::Relaxed);
            if speaking && let Ok(n) = encoder.encode_float(frame, &mut packet) {
                send(&packet[..n], &mut counter);
                last_sent = Instant::now();
            }
        }
        pending.drain(..used);

        if last_sent.elapsed() >= KEEPALIVE {
            send(&[], &mut counter);
            last_sent = Instant::now();
        }
    }
}

fn recv_thread(
    sock: UdpSocket,
    cipher: Cipher,
    mixer: Arc<Mutex<Mixer>>,
    shared: Arc<VoiceShared>,
    stop: Arc<AtomicBool>,
) {
    let mut buf = vec![0u8; 2048];
    let mut pcm = vec![0f32; FRAME_SAMPLES * 6];
    let mut decoders: HashMap<u32, opus::Decoder> = HashMap::new();
    let mut last_counter = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let n = match sock.recv(&mut buf) {
            Ok(n) => n,
            Err(_) => continue, // timeout, or ICMP noise on Windows
        };
        let Some((counter, speaker, opus_data)) = voice::open_down(&cipher, &buf[..n]) else {
            continue;
        };
        if counter <= last_counter {
            continue;
        }
        last_counter = counter;
        shared
            .speakers
            .lock()
            .unwrap()
            .insert(speaker, Instant::now());
        if shared.deafened.load(Ordering::Relaxed) {
            continue;
        }
        let dec = match decoders.entry(speaker) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => {
                match opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono) {
                    Ok(d) => v.insert(d),
                    Err(_) => continue,
                }
            }
        };
        if let Ok(samples) = dec.decode_float(&opus_data, &mut pcm, false) {
            mixer.lock().unwrap().push(speaker, &pcm[..samples]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_ratio() {
        let mut r = Resampler::new(44_100, 48_000);
        let mut out = Vec::new();
        r.process(&vec![0.5; 44_100], &mut out);
        assert!((out.len() as i64 - 48_000).abs() < 3, "{}", out.len());
        assert!(out.iter().all(|s| (s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn jitter_buffer() {
        let mut m = Mixer::default();
        m.push(1, &[0.1; FRAME_SAMPLES]);
        assert_eq!(m.next_sample(), 0.0, "waits for 60 ms before playing");
        m.push(1, &[0.1; FRAME_SAMPLES * 2]);
        assert!((m.next_sample() - 0.1).abs() < 1e-6);
        m.push(2, &[0.0; JITTER_MAX * 2]);
        assert!(m.tracks[&2].buf.len() <= JITTER_MAX);
    }

    #[test]
    fn per_person_gain() {
        let mut m = Mixer::default();
        m.set_gain(7, 0.5);
        m.push(7, &vec![0.4; JITTER_START]);
        m.push(9, &vec![0.2; JITTER_START]);
        assert!((m.next_sample() - (0.2 + 0.2)).abs() < 1e-6);
        // Silencing someone already talking takes effect on the next sample.
        m.set_gain(9, 0.0);
        assert!((m.next_sample() - 0.2).abs() < 1e-6);
        m.set_gain(7, 9.0);
        assert!(
            (m.next_sample() - 0.8).abs() < 1e-6,
            "gain is capped at 2.0"
        );
    }
}
