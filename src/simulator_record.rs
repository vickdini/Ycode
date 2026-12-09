//! Screen recording, like `xcrun simctl io <device> recordVideo`: the
//! simulated screen goes to an H.264 MP4 file (or an animated GIF when the
//! path ends in `.gif`) in real time, with no external tools.
//!
//! Entry points: `ycode simulate <app> --record <file>` (and
//! `--record-with-frame <file>` for the device bezel), `YCODE_RECORD` (and
//! `YCODE_RECORD_WITH_FRAME`) for every runner, the preview window's File →
//! Record Screen, and the `start_recording` and `stop_recording` commands of
//! the MCP control connection (simulator_control.rs).
//!
//! Frames arrive whenever the app draws. The runners hand each new frame to
//! [`offer`], which only copies it into a one-frame slot, so the emulation
//! never waits for the encoder. An encoder thread samples the slot on a
//! wall-clock timeline of `YCODE_RECORD_FPS` (default 30) frames a second,
//! repeating the last picture until a newer one arrives and skipping frames
//! that were replaced before it got to them, so the video is as long as the
//! recording and shows what was on the screen at each moment.
//!
//! H.264 comes from OpenH264, which the `openh264` crate compiles from source;
//! the MP4 container is written here. The file is complete every second, so a
//! recording that ends because the process was killed still plays.

use std::{
    fs::File,
    io::{Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::{simulator_canvas::RenderedFrame, simulator_device::DeviceProfile};

/// Pictures a second when `YCODE_RECORD_FPS` doesn't say.
const DEFAULT_FPS: u32 = 30;
/// The largest MP4 picture: within 1920 x 1080 either way up, which H.264
/// level 4 and the video sites take. An iPhone's 1170 x 2532 screen records
/// at 886 x 1920.
const MP4_MAX: (u32, u32) = (1920, 1080);
/// The largest GIF picture, which GIFs need to stay small.
const GIF_MAX: (u32, u32) = (720, 480);
/// What shows around the device in a framed recording, and around a picture
/// that changed shape (a rotation) mid-recording.
const BACKGROUND: [u8; 3] = [242, 242, 247];

/// What to record and how.
#[derive(Clone, Debug)]
pub struct RecordOptions {
    pub path: PathBuf,
    /// Draw the device around the screen, as `--screenshot-with-frame` does.
    pub framed: Option<DeviceProfile>,
    pub fps: u32,
}

impl RecordOptions {
    pub fn new(path: PathBuf, framed: Option<DeviceProfile>) -> Self {
        let fps = std::env::var("YCODE_RECORD_FPS")
            .ok()
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|fps| (1..=60).contains(fps))
            .unwrap_or(DEFAULT_FPS);
        Self { path, framed, fps }
    }

    /// `YCODE_RECORD_WITH_FRAME`, else `YCODE_RECORD`, if set.
    pub fn from_env(device: DeviceProfile) -> Option<Self> {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
        if let Some(path) = var("YCODE_RECORD_WITH_FRAME") {
            return Some(Self::new(path, Some(device)));
        }
        var("YCODE_RECORD").map(|path| Self::new(path, None))
    }

    fn gif(&self) -> bool {
        self.path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("gif"))
    }
}

/// A finished recording.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub path: PathBuf,
    pub seconds: f64,
    pub frames: u64,
    pub width: u32,
    pub height: u32,
}

impl Summary {
    pub fn describe(&self) -> String {
        format!(
            "Saved the recording to {} ({:.1} s, {} frames, {} x {}).",
            self.path.display(),
            self.seconds,
            self.frames,
            self.width,
            self.height
        )
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.to_string_lossy(),
            "seconds": (self.seconds * 1000.0).round() / 1000.0,
            "frames": self.frames,
            "width": self.width,
            "height": self.height,
        })
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static RECORDER: Mutex<Option<Recorder>> = Mutex::new(None);

/// Whether a recording is running.
pub fn is_recording() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Starts recording to `options.path`, from `current` (the screen as it is
/// now) if given, else from the next frame.
pub fn start(options: RecordOptions, current: Option<&RenderedFrame>) -> Result<PathBuf, String> {
    let mut recorder = RECORDER.lock().unwrap_or_else(|poison| poison.into_inner());
    if recorder.is_some() {
        return Err("A recording is already running; stop it first.".into());
    }
    let started = Recorder::start(options)?;
    let path = started.path.clone();
    if let Some(frame) = current {
        started.shared.offer(frame);
    }
    *recorder = Some(started);
    ACTIVE.store(true, Ordering::Relaxed);
    Ok(path)
}

/// Starts the recording `YCODE_RECORD` or `YCODE_RECORD_WITH_FRAME` asks for.
pub fn start_from_env(device: DeviceProfile) -> Result<(), String> {
    if let Some(options) = RecordOptions::from_env(device) {
        let path = start(options, None)?;
        eprintln!("Recording the screen to {}.", path.display());
    }
    Ok(())
}

/// Hands a new frame to the recording, if one is running. It only copies
/// the frame; the encoder thread does the rest.
pub fn offer(frame: &RenderedFrame) {
    if !is_recording() {
        return;
    }
    let shared = RECORDER
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .map(|recorder| Arc::clone(&recorder.shared));
    if let Some(shared) = shared {
        shared.offer(frame);
    }
}

/// Stops the recording and finishes its file.
pub fn stop() -> Result<Summary, String> {
    let recorder = RECORDER.lock().unwrap_or_else(|poison| poison.into_inner()).take();
    ACTIVE.store(false, Ordering::Relaxed);
    recorder.ok_or_else(|| "No recording is running.".to_owned())?.stop()
}

/// Stops a running recording, if any, and reports where it went.
pub fn finish_and_report() {
    if is_recording() {
        match stop() {
            Ok(summary) => eprintln!("{}", summary.describe()),
            Err(error) => eprintln!("ycode: the recording failed: {error}"),
        }
    }
}

/// The newest frame the encoder hasn't taken, and when recording started.
#[derive(Default)]
struct Slot {
    frame: Option<RenderedFrame>,
    /// A taken frame's pixels, for the next copy to reuse.
    spare: Vec<u8>,
    /// When the first frame arrived: the video's time zero.
    started: Option<Instant>,
    stopped: Option<Instant>,
}

#[derive(Default)]
struct Shared {
    slot: Mutex<Slot>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn offer(&self, frame: &RenderedFrame) {
        let mut slot = self.lock();
        if slot.stopped.is_some() {
            return;
        }
        slot.started.get_or_insert_with(Instant::now);
        let mut pixels = match slot.frame.take() {
            Some(old) => old.pixels,
            None => std::mem::take(&mut slot.spare),
        };
        pixels.clone_from(&frame.pixels);
        slot.frame = Some(RenderedFrame { pixels, ..*frame });
        drop(slot);
        self.wake.notify_one();
    }
}

struct Recorder {
    path: PathBuf,
    shared: Arc<Shared>,
    thread: JoinHandle<Result<Summary, String>>,
}

impl Recorder {
    fn start(options: RecordOptions) -> Result<Self, String> {
        let path = absolute(&options.path);
        if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
        }
        let file = File::create(&path).map_err(|error| format!("Could not create {}: {error}", path.display()))?;
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        let options = RecordOptions { path: path.clone(), ..options };
        let thread = thread::Builder::new()
            .name("ycode-recorder".into())
            .spawn(move || encode_loop(&worker, &options, file))
            .map_err(|error| format!("Could not start the recorder: {error}"))?;
        Ok(Self { path, shared, thread })
    }

    fn stop(self) -> Result<Summary, String> {
        self.shared.lock().stopped = Some(Instant::now());
        self.shared.wake.notify_one();
        let result = self
            .thread
            .join()
            .unwrap_or_else(|_| Err("The recorder stopped unexpectedly.".into()));
        if result.is_err() {
            let _ = std::fs::remove_file(&self.path);
        }
        result
    }
}

fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    std::env::current_dir().map_or_else(|_| path.to_path_buf(), |dir| dir.join(path))
}

/// The constant-rate timeline: output frame `n` covers
/// `[n / fps, (n + 1) / fps)` seconds after the first frame arrived.
#[derive(Clone, Copy, Debug)]
struct Timeline {
    fps: u32,
    emitted: u64,
}

impl Timeline {
    fn new(fps: u32) -> Self {
        Self { fps, emitted: 0 }
    }

    /// How many frames to write now, `elapsed` into the recording, so that
    /// every frame whose interval has begun is out.
    fn due(&mut self, elapsed: Duration) -> u64 {
        let target = (elapsed.as_nanos() * u128::from(self.fps) / 1_000_000_000) as u64 + 1;
        self.take(target)
    }

    /// How many frames to write when the recording stops after `elapsed`:
    /// enough for the video to last as long, and at least one.
    fn finish(&mut self, elapsed: Duration) -> u64 {
        let target = (elapsed.as_nanos() * u128::from(self.fps) + 500_000_000) / 1_000_000_000;
        self.take((target as u64).max(1))
    }

    fn take(&mut self, target: u64) -> u64 {
        let due = target.saturating_sub(self.emitted);
        self.emitted += due;
        due
    }

    /// When the next frame's interval begins.
    fn next_at(&self) -> Duration {
        Duration::from_nanos(self.emitted * 1_000_000_000 / u64::from(self.fps))
    }
}

/// An opaque RGBA picture at the output size.
struct Picture {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

/// Where pictures go: an MP4 or a GIF.
trait Sink {
    /// Writes `picture` as the next frame; `fresh` says it differs from the
    /// one before.
    fn frame(&mut self, picture: &Picture, fresh: bool) -> Result<(), String>;
    fn finish(self: Box<Self>) -> Result<(), String>;
}

fn encode_loop(shared: &Shared, options: &RecordOptions, file: File) -> Result<Summary, String> {
    let mut timeline = Timeline::new(options.fps);
    let mut sink: Option<Box<dyn Sink>> = None;
    let mut picture: Option<Picture> = None;
    let mut fresh = false;
    let mut file = Some(file);
    loop {
        let mut slot = shared.lock();
        // Wait for a new frame, the next frame's time, or the stop.
        loop {
            if slot.stopped.is_some() || slot.frame.is_some() {
                break;
            }
            match slot.started {
                Some(started) if picture.is_some() => {
                    let wait = (started + timeline.next_at()).saturating_duration_since(Instant::now());
                    if wait.is_zero() {
                        break;
                    }
                    slot = shared.wake.wait_timeout(slot, wait).unwrap_or_else(|p| p.into_inner()).0;
                }
                _ => slot = shared.wake.wait(slot).unwrap_or_else(|p| p.into_inner()),
            }
        }
        let frame = slot.frame.take();
        let (started, stopped) = (slot.started, slot.stopped);
        drop(slot);
        if let Some(frame) = frame {
            let size = picture.as_ref().map(|picture| (picture.width, picture.height));
            let next = prepare(&frame, options, size)?;
            shared.lock().spare = frame.pixels;
            if sink.is_none()
                && let Some(file) = file.take()
            {
                sink = Some(if options.gif() {
                    Box::new(GifSink::new(file, next.width, next.height, options.fps)?)
                } else {
                    Box::new(Mp4Sink::new(file, next.width, next.height, options.fps)?)
                });
            }
            picture = Some(next);
            fresh = true;
        }
        let (Some(started), Some(sink_ref), Some(current)) = (started, sink.as_mut(), picture.as_ref()) else {
            if stopped.is_some() {
                return Err("The app showed no frame to record.".into());
            }
            continue;
        };
        let due = match stopped {
            Some(stopped) => timeline.finish(stopped.saturating_duration_since(started)),
            None => timeline.due(started.elapsed()),
        };
        for _ in 0..due {
            sink_ref.frame(current, fresh)?;
            fresh = false;
        }
        if stopped.is_some() {
            let (width, height) = (current.width, current.height);
            sink.take().expect("the sink exists").finish()?;
            return Ok(Summary {
                path: options.path.clone(),
                seconds: timeline.emitted as f64 / f64::from(options.fps),
                frames: timeline.emitted,
                width,
                height,
            });
        }
    }
}

/// The largest even size with `width`'s and `height`'s aspect that fits in
/// `max` (long side, short side) and isn't larger than the frame.
fn fit_size(width: u32, height: u32, max: (u32, u32)) -> (u32, u32) {
    let (long, short) = (width.max(height) as f64, width.min(height) as f64);
    let scale = (max.0 as f64 / long).min(max.1 as f64 / short).min(1.0);
    let even = |value: u32| (((f64::from(value) * scale + 1e-6) as u32) & !1).max(2);
    (even(width), even(height))
}

/// The frame as the video shows it: with the device around it if asked,
/// scaled to fit `size` (the first picture's size, else the largest the
/// format takes), on the background.
fn prepare(frame: &RenderedFrame, options: &RecordOptions, size: Option<(u32, u32)>) -> Result<Picture, String> {
    let max = if options.gif() { GIF_MAX } else { MP4_MAX };
    let composed;
    let frame = match options.framed {
        Some(profile) => {
            // Shrink the screen first, so the device is drawn at the size
            // the video needs rather than at full resolution.
            let orientation = crate::simulator_device::DeviceOrientation::from_frame(frame);
            let bezel = crate::simulator_bezel::env_switch("YCODE_PREVIEW_BEZEL");
            let layout = crate::simulator_bezel::FrameLayout::new(profile, orientation, bezel);
            let px_per_pt = f64::from(frame.width) / orientation.logical_size(profile)[0];
            let full = (
                (f64::from(layout.size.x) * px_per_pt).round() as u32,
                (f64::from(layout.size.y) * px_per_pt).round() as u32,
            );
            let target = size.unwrap_or_else(|| fit_size(full.0, full.1, max));
            let factor = (f64::from(target.0) / f64::from(full.0)).min(f64::from(target.1) / f64::from(full.1));
            let shrunk;
            let screen = if factor < 0.9 {
                let (width, height) = (
                    ((f64::from(frame.width) * factor).round() as u32).max(1),
                    ((f64::from(frame.height) * factor).round() as u32).max(1),
                );
                shrunk = RenderedFrame {
                    width,
                    height,
                    pixels: image::imageops::thumbnail(&view(frame)?, width, height).into_raw(),
                    ..*frame
                };
                &shrunk
            } else {
                frame
            };
            composed = crate::simulator_bezel::compose(
                screen,
                profile,
                bezel,
                crate::simulator_bezel::env_switch("YCODE_PREVIEW_STATUS_BAR"),
            )?;
            &composed
        }
        None => frame,
    };
    let (width, height) = size.unwrap_or_else(|| fit_size(frame.width, frame.height, max));
    // Fit inside the picture, keeping the frame's shape.
    let scale = (f64::from(width) / f64::from(frame.width)).min(f64::from(height) / f64::from(frame.height));
    let fitted = (
        ((f64::from(frame.width) * scale).round() as u32).clamp(1, width),
        ((f64::from(frame.height) * scale).round() as u32).clamp(1, height),
    );
    let source = view(frame)?;
    let resized;
    let pixels: &[u8] = if fitted == (frame.width, frame.height) {
        &frame.pixels
    } else {
        // Area averaging: fast, and sharp enough for a smaller picture.
        resized = image::imageops::thumbnail(&source, fitted.0, fitted.1);
        resized.as_raw()
    };
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for _ in 0..width * height {
        rgba.extend_from_slice(&[BACKGROUND[0], BACKGROUND[1], BACKGROUND[2], 255]);
    }
    let (left, top) = ((width - fitted.0) / 2, (height - fitted.1) / 2);
    for (y, row) in pixels.chunks_exact(fitted.0 as usize * 4).enumerate() {
        let start = (((top + y as u32) * width + left) * 4) as usize;
        for (out, pixel) in rgba[start..start + row.len()].as_chunks_mut::<4>().0.iter_mut().zip(row.as_chunks::<4>().0) {
            let alpha = u32::from(pixel[3]);
            for channel in 0..3 {
                out[channel] =
                    ((u32::from(pixel[channel]) * alpha + u32::from(out[channel]) * (255 - alpha) + 127) / 255) as u8;
            }
        }
    }
    Ok(Picture { width, height, rgba })
}

/// The frame's pixels as an image, without copying them.
fn view(frame: &RenderedFrame) -> Result<image::ImageBuffer<image::Rgba<u8>, &[u8]>, String> {
    image::ImageBuffer::from_raw(frame.width, frame.height, &frame.pixels[..]).ok_or_else(|| "The frame has the wrong size.".to_owned())
}

/// RGBA to 4:2:0 YUV with BT.709 limited-range coefficients, as the
/// stream's VUI says.
fn rgba_to_i420(picture: &Picture, yuv: &mut Vec<u8>) {
    let (width, height) = (picture.width as usize, picture.height as usize);
    yuv.resize(width * height * 3 / 2, 0);
    let (luma, chroma) = yuv.split_at_mut(width * height);
    let (u_plane, v_plane) = chroma.split_at_mut(width * height / 4);
    let pixel = |x: usize, y: usize| {
        let offset = (y * width + x) * 4;
        let p = &picture.rgba[offset..offset + 3];
        (i32::from(p[0]), i32::from(p[1]), i32::from(p[2]))
    };
    for y in 0..height {
        for x in 0..width {
            let (r, g, b) = pixel(x, y);
            luma[y * width + x] = (16 + ((47 * r + 157 * g + 16 * b + 128) >> 8)) as u8;
        }
    }
    for y in 0..height / 2 {
        for x in 0..width / 2 {
            let (mut r, mut g, mut b) = (0, 0, 0);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = pixel(2 * x + dx, 2 * y + dy);
                r += p.0;
                g += p.1;
                b += p.2;
            }
            let (r, g, b) = ((r + 2) / 4, (g + 2) / 4, (b + 2) / 4);
            let index = y * (width / 2) + x;
            u_plane[index] = (128 + ((-26 * r - 86 * g + 112 * b + 128) >> 8)).clamp(0, 255) as u8;
            v_plane[index] = (128 + ((112 * r - 102 * g - 10 * b + 128) >> 8)).clamp(0, 255) as u8;
        }
    }
}

/// H.264 into MP4.
struct Mp4Sink {
    encoder: openh264::encoder::Encoder,
    mp4: Mp4Writer,
    yuv: Vec<u8>,
    fps: u32,
    sample: Vec<u8>,
}

impl Mp4Sink {
    fn new(file: File, width: u32, height: u32, fps: u32) -> Result<Self, String> {
        use openh264::encoder::{
            BitRate, Complexity, EncoderConfig, FrameRate, IntraFramePeriod, RateControlMode, UsageType, VuiConfig,
        };
        // About 0.12 bits a pixel at 30 frames a second: sharp text, and a
        // minute of a phone screen is a few tens of megabytes.
        let bitrate = (u64::from(width) * u64::from(height) * 4).clamp(500_000, 12_000_000) as u32;
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Quality)
            .bitrate(BitRate::from_bps(bitrate))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            // Every frame goes in the file, so the timeline stays exact.
            .skip_frames(false)
            // A key frame every two seconds, for seeking.
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 2))
            .vui(VuiConfig::bt709())
            // Neither works for screen content; OpenH264 warns and turns them off.
            .complexity(Complexity::Low)
            .adaptive_quantization(false)
            .background_detection(false);
        let mut encoder =
            openh264::encoder::Encoder::with_api_config(openh264::OpenH264API::from_source(), config)
                .map_err(|error| format!("Could not start the H.264 encoder: {error}"))?;
        // Quiet from the start: the crate only quiets it after the first
        // frame's set-up, which warns that the bit rate is a target only
        // when no frame may be skipped.
        let mut quiet: std::ffi::c_int = openh264_sys2::WELS_LOG_QUIET;
        // SAFETY: the option takes a pointer to an int that it reads at once.
        unsafe {
            encoder
                .raw_api()
                .set_option(openh264_sys2::ENCODER_OPTION_TRACE_LEVEL, (&raw mut quiet).cast());
        }
        Ok(Self {
            encoder,
            mp4: Mp4Writer::new(file, width, height, fps)?,
            yuv: Vec::new(),
            fps,
            sample: Vec::new(),
        })
    }
}

impl Sink for Mp4Sink {
    fn frame(&mut self, picture: &Picture, fresh: bool) -> Result<(), String> {
        if fresh || self.yuv.is_empty() {
            rgba_to_i420(picture, &mut self.yuv);
        }
        let source = openh264::formats::YUVSlices::new(
            {
                let (w, h) = (picture.width as usize, picture.height as usize);
                let (y, rest) = self.yuv.split_at(w * h);
                let (u, v) = rest.split_at(w * h / 4);
                (y, u, v)
            },
            (picture.width as usize, picture.height as usize),
            (picture.width as usize, picture.width as usize / 2, picture.width as usize / 2),
        );
        let timestamp = openh264::Timestamp::from_millis(self.mp4.samples() * 1000 / u64::from(self.fps));
        let stream = self
            .encoder
            .encode_at(&source, timestamp)
            .map_err(|error| format!("H.264 encoding failed: {error}"))?;
        // Annex B NAL units to the MP4's length-prefixed ones; the parameter
        // sets go in the sample description.
        self.sample.clear();
        let mut sync = false;
        for layer in 0..stream.num_layers() {
            let Some(layer) = stream.layer(layer) else { continue };
            for index in 0..layer.nal_count() {
                let Some(nal) = layer.nal_unit(index).map(strip_start_code) else { continue };
                let Some(&header) = nal.first() else { continue };
                match header & 0x1f {
                    7 => self.mp4.set_sps(nal),
                    8 => self.mp4.set_pps(nal),
                    kind => {
                        sync |= kind == 5;
                        self.sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                        self.sample.extend_from_slice(nal);
                    }
                }
            }
        }
        if self.sample.is_empty() {
            return Err("The H.264 encoder skipped a frame.".into());
        }
        self.mp4.add_sample(&self.sample, sync)
    }

    fn finish(self: Box<Self>) -> Result<(), String> {
        let mut this = *self;
        this.mp4.finish()
    }
}

fn strip_start_code(nal: &[u8]) -> &[u8] {
    nal.strip_prefix(&[0, 0, 0, 1])
        .or_else(|| nal.strip_prefix(&[0, 0, 1]))
        .unwrap_or(nal)
}

/// A minimal MP4 writer for one H.264 track at a constant frame rate. The
/// file is `ftyp`, then `mdat` with the samples, then `moov`, which is
/// rewritten after the samples every second, so the file on disk is
/// always a playable video of everything up to the last second.
struct Mp4Writer {
    file: File,
    width: u32,
    height: u32,
    fps: u32,
    sps: Vec<u8>,
    pps: Vec<u8>,
    /// Where `mdat` starts.
    mdat_at: u64,
    /// The end of the samples written to the file.
    data_end: u64,
    /// Samples not yet in the file.
    pending: Vec<u8>,
    sizes: Vec<u32>,
    offsets: Vec<u64>,
    /// 1-based numbers of the key frames.
    sync: Vec<u32>,
}

const MP4_TIMESCALE: u32 = 1000;

impl Mp4Writer {
    fn new(mut file: File, width: u32, height: u32, fps: u32) -> Result<Self, String> {
        let mut head = Vec::new();
        mp4_box(&mut head, b"ftyp", |b| {
            b.extend_from_slice(b"isom");
            b.extend_from_slice(&0x200u32.to_be_bytes());
            for brand in [b"isom", b"iso2", b"avc1", b"mp41"] {
                b.extend_from_slice(brand);
            }
        });
        let mdat_at = head.len() as u64;
        // A 64-bit size, filled in at each checkpoint.
        head.extend_from_slice(&1u32.to_be_bytes());
        head.extend_from_slice(b"mdat");
        head.extend_from_slice(&16u64.to_be_bytes());
        file.write_all(&head).map_err(write_error)?;
        Ok(Self {
            file,
            width,
            height,
            fps,
            sps: Vec::new(),
            pps: Vec::new(),
            mdat_at,
            data_end: head.len() as u64,
            pending: Vec::new(),
            sizes: Vec::new(),
            offsets: Vec::new(),
            sync: Vec::new(),
        })
    }

    fn samples(&self) -> u64 {
        self.sizes.len() as u64
    }

    fn set_sps(&mut self, nal: &[u8]) {
        self.sps = nal.to_vec();
    }

    fn set_pps(&mut self, nal: &[u8]) {
        self.pps = nal.to_vec();
    }

    fn add_sample(&mut self, data: &[u8], sync: bool) -> Result<(), String> {
        self.offsets.push(self.data_end + self.pending.len() as u64);
        self.sizes.push(data.len() as u32);
        self.pending.extend_from_slice(data);
        if sync || self.sizes.len() == 1 {
            self.sync.push(self.sizes.len() as u32);
        }
        if self.sizes.len().is_multiple_of(self.fps as usize) {
            self.checkpoint()?;
        }
        Ok(())
    }

    /// Writes the pending samples and a `moov` for everything so far.
    fn checkpoint(&mut self) -> Result<(), String> {
        if self.sps.is_empty() || self.pps.is_empty() {
            return Err("The H.264 encoder gave no parameter sets.".into());
        }
        // One write of the new samples and the new `moov` over the old one,
        // then the `mdat` size: a kill in between is the only way to lose
        // the file.
        let write_at = self.data_end;
        let mut tail = std::mem::take(&mut self.pending);
        self.data_end += tail.len() as u64;
        self.moov(&mut tail);
        let end = write_at + tail.len() as u64;
        self.file.seek(SeekFrom::Start(write_at)).map_err(write_error)?;
        self.file.write_all(&tail).map_err(write_error)?;
        self.file.set_len(end).map_err(write_error)?;
        self.file.seek(SeekFrom::Start(self.mdat_at + 8)).map_err(write_error)?;
        self.file
            .write_all(&(self.data_end - self.mdat_at).to_be_bytes())
            .map_err(write_error)?;
        self.file.flush().map_err(write_error)?;
        tail.clear();
        self.pending = tail;
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        self.checkpoint()?;
        self.file.sync_all().map_err(write_error)
    }

    /// Appends the `moov` box to `out`.
    fn moov(&self, out: &mut Vec<u8>) {
        let count = self.sizes.len() as u32;
        // The track counts in thousandths of a frame, so each frame lasts
        // exactly 1000; the movie counts in milliseconds.
        let media_timescale = self.fps * 1000;
        let media_duration = u64::from(count) * 1000;
        let duration = u64::from(count) * u64::from(MP4_TIMESCALE) / u64::from(self.fps);
        let matrix = |b: &mut Vec<u8>| {
            for value in [0x10000u32, 0, 0, 0, 0x10000, 0, 0, 0, 0x4000_0000] {
                b.extend_from_slice(&value.to_be_bytes());
            }
        };
        mp4_box(out, b"moov", |b| {
            mp4_full_box(b, b"mvhd", 1, 0, |b| {
                b.extend_from_slice(&[0; 16]); // creation and modification times
                b.extend_from_slice(&MP4_TIMESCALE.to_be_bytes());
                b.extend_from_slice(&duration.to_be_bytes());
                b.extend_from_slice(&0x10000u32.to_be_bytes()); // rate 1.0
                b.extend_from_slice(&0x100u16.to_be_bytes()); // volume 1.0
                b.extend_from_slice(&[0; 10]);
                matrix(b);
                b.extend_from_slice(&[0; 24]);
                b.extend_from_slice(&2u32.to_be_bytes()); // next track ID
            });
            mp4_box(b, b"trak", |b| {
                mp4_full_box(b, b"tkhd", 1, 3, |b| {
                    b.extend_from_slice(&[0; 16]);
                    b.extend_from_slice(&1u32.to_be_bytes()); // track ID
                    b.extend_from_slice(&[0; 4]);
                    b.extend_from_slice(&duration.to_be_bytes());
                    b.extend_from_slice(&[0; 8]);
                    b.extend_from_slice(&[0; 4]); // layer, alternate group
                    b.extend_from_slice(&[0; 4]); // volume, reserved
                    matrix(b);
                    b.extend_from_slice(&(self.width << 16).to_be_bytes());
                    b.extend_from_slice(&(self.height << 16).to_be_bytes());
                });
                mp4_box(b, b"mdia", |b| {
                    mp4_full_box(b, b"mdhd", 1, 0, |b| {
                        b.extend_from_slice(&[0; 16]);
                        b.extend_from_slice(&media_timescale.to_be_bytes());
                        b.extend_from_slice(&media_duration.to_be_bytes());
                        b.extend_from_slice(&0x55c4u16.to_be_bytes()); // "und"
                        b.extend_from_slice(&[0; 2]);
                    });
                    mp4_full_box(b, b"hdlr", 0, 0, |b| {
                        b.extend_from_slice(&[0; 4]);
                        b.extend_from_slice(b"vide");
                        b.extend_from_slice(&[0; 12]);
                        b.extend_from_slice(b"VideoHandler\0");
                    });
                    mp4_box(b, b"minf", |b| {
                        mp4_full_box(b, b"vmhd", 0, 1, |b| b.extend_from_slice(&[0; 8]));
                        mp4_box(b, b"dinf", |b| {
                            mp4_full_box(b, b"dref", 0, 0, |b| {
                                b.extend_from_slice(&1u32.to_be_bytes());
                                mp4_full_box(b, b"url ", 0, 1, |_| {});
                            });
                        });
                        mp4_box(b, b"stbl", |b| {
                            mp4_full_box(b, b"stsd", 0, 0, |b| {
                                b.extend_from_slice(&1u32.to_be_bytes());
                                self.avc1(b);
                            });
                            mp4_full_box(b, b"stts", 0, 0, |b| {
                                b.extend_from_slice(&1u32.to_be_bytes());
                                b.extend_from_slice(&count.to_be_bytes());
                                b.extend_from_slice(&1000u32.to_be_bytes());
                            });
                            mp4_full_box(b, b"stss", 0, 0, |b| {
                                b.extend_from_slice(&(self.sync.len() as u32).to_be_bytes());
                                for number in &self.sync {
                                    b.extend_from_slice(&number.to_be_bytes());
                                }
                            });
                            mp4_full_box(b, b"stsc", 0, 0, |b| {
                                b.extend_from_slice(&1u32.to_be_bytes());
                                for value in [1u32, 1, 1] {
                                    b.extend_from_slice(&value.to_be_bytes());
                                }
                            });
                            mp4_full_box(b, b"stsz", 0, 0, |b| {
                                b.extend_from_slice(&0u32.to_be_bytes());
                                b.extend_from_slice(&count.to_be_bytes());
                                for size in &self.sizes {
                                    b.extend_from_slice(&size.to_be_bytes());
                                }
                            });
                            if self.data_end <= u64::from(u32::MAX) {
                                mp4_full_box(b, b"stco", 0, 0, |b| {
                                    b.extend_from_slice(&count.to_be_bytes());
                                    for &offset in &self.offsets {
                                        b.extend_from_slice(&(offset as u32).to_be_bytes());
                                    }
                                });
                            } else {
                                mp4_full_box(b, b"co64", 0, 0, |b| {
                                    b.extend_from_slice(&count.to_be_bytes());
                                    for offset in &self.offsets {
                                        b.extend_from_slice(&offset.to_be_bytes());
                                    }
                                });
                            }
                        });
                    });
                });
            });
        });
    }

    /// The `avc1` sample entry with its `avcC` decoder configuration.
    fn avc1(&self, out: &mut Vec<u8>) {
        mp4_box(out, b"avc1", |b| {
            b.extend_from_slice(&[0; 6]);
            b.extend_from_slice(&1u16.to_be_bytes()); // data reference index
            b.extend_from_slice(&[0; 16]);
            b.extend_from_slice(&(self.width as u16).to_be_bytes());
            b.extend_from_slice(&(self.height as u16).to_be_bytes());
            b.extend_from_slice(&0x0048_0000u32.to_be_bytes()); // 72 dpi
            b.extend_from_slice(&0x0048_0000u32.to_be_bytes());
            b.extend_from_slice(&[0; 4]);
            b.extend_from_slice(&1u16.to_be_bytes()); // frames per sample
            let mut name = [0u8; 32];
            let label = b"Ycode H.264";
            name[0] = label.len() as u8;
            name[1..=label.len()].copy_from_slice(label);
            b.extend_from_slice(&name);
            b.extend_from_slice(&0x18u16.to_be_bytes()); // depth
            b.extend_from_slice(&(-1i16).to_be_bytes());
            mp4_box(b, b"avcC", |b| {
                b.push(1);
                b.extend_from_slice(&self.sps[1..4]); // profile, compatibility, level
                b.push(0xff); // 4-byte NAL lengths
                b.push(0xe1); // one SPS
                b.extend_from_slice(&(self.sps.len() as u16).to_be_bytes());
                b.extend_from_slice(&self.sps);
                b.push(1);
                b.extend_from_slice(&(self.pps.len() as u16).to_be_bytes());
                b.extend_from_slice(&self.pps);
            });
        });
    }
}

fn write_error(error: std::io::Error) -> String {
    format!("Could not write the recording: {error}")
}

/// Appends a box: its size, type, and the contents `fill` writes.
fn mp4_box(out: &mut Vec<u8>, kind: &[u8; 4], fill: impl FnOnce(&mut Vec<u8>)) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(kind);
    fill(out);
    let size = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&size.to_be_bytes());
}

/// A box with a version and flags.
fn mp4_full_box(out: &mut Vec<u8>, kind: &[u8; 4], version: u8, flags: u32, fill: impl FnOnce(&mut Vec<u8>)) {
    mp4_box(out, kind, |b| {
        b.extend_from_slice(&((u32::from(version) << 24) | flags).to_be_bytes());
        fill(b);
    });
}

/// An animated GIF: a frame each time the picture changes, shown for as
/// long as it lasted.
struct GifSink {
    encoder: gif::Encoder<File>,
    fps: u32,
    /// The picture waiting for its duration, as a GIF frame.
    held: Option<gif::Frame<'static>>,
    /// Frames of the timeline written, and of them, those before `held`.
    frames: u64,
    held_from: u64,
}

impl GifSink {
    fn new(file: File, width: u32, height: u32, fps: u32) -> Result<Self, String> {
        let mut encoder =
            gif::Encoder::new(file, width as u16, height as u16, &[]).map_err(|error| error.to_string())?;
        encoder.set_repeat(gif::Repeat::Infinite).map_err(|error| error.to_string())?;
        Ok(Self { encoder, fps, held: None, frames: 0, held_from: 0 })
    }

    /// Writes the held frame, shown until timeline frame `until`.
    fn flush(&mut self, until: u64) -> Result<(), String> {
        if let Some(mut frame) = self.held.take() {
            // In hundredths of a second, rounded on the whole timeline so
            // the delays add up to the video's length.
            let centis = |frames: u64| (frames * 100 + u64::from(self.fps) / 2) / u64::from(self.fps);
            frame.delay = (centis(until) - centis(self.held_from)).clamp(1, u64::from(u16::MAX)) as u16;
            self.encoder.write_frame(&frame).map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

impl Sink for GifSink {
    fn frame(&mut self, picture: &Picture, fresh: bool) -> Result<(), String> {
        if fresh || self.held.is_none() {
            self.flush(self.frames)?;
            let mut rgba = picture.rgba.clone();
            self.held = Some(gif::Frame::from_rgba_speed(picture.width as u16, picture.height as u16, &mut rgba, 10));
            self.held_from = self.frames;
        }
        self.frames += 1;
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), String> {
        self.flush(self.frames)?;
        let file = self.encoder.into_inner().map_err(|error| error.to_string())?;
        file.sync_all().map_err(write_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The boxes in `data`, as (type, contents).
    fn boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
        let mut out = Vec::new();
        let mut at = 0;
        while at + 8 <= data.len() {
            let mut size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            let kind: [u8; 4] = data[at + 4..at + 8].try_into().unwrap();
            let mut header = 8;
            if size == 1 {
                size = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize;
                header = 16;
            }
            assert!(size >= header && at + size <= data.len(), "box {kind:?} overruns the file");
            out.push((kind, &data[at + header..at + size]));
            at += size;
        }
        assert_eq!(at, data.len(), "trailing bytes after the boxes");
        out
    }

    /// The contents of the box at `path`, each step a child of the last.
    fn find<'a>(data: &'a [u8], path: &[&[u8; 4]]) -> &'a [u8] {
        let (first, rest) = path.split_first().unwrap();
        let contents = boxes(data)
            .into_iter()
            .find(|(kind, _)| kind == *first)
            .unwrap_or_else(|| panic!("no {:?}", std::str::from_utf8(*first)))
            .1;
        if rest.is_empty() { contents } else { find(contents, rest) }
    }

    fn u32_at(data: &[u8], at: usize) -> u32 {
        u32::from_be_bytes(data[at..at + 4].try_into().unwrap())
    }

    fn u64_at(data: &[u8], at: usize) -> u64 {
        u64::from_be_bytes(data[at..at + 8].try_into().unwrap())
    }

    fn solid(width: u32, height: u32, color: [u8; 3]) -> Picture {
        let rgba = (0..width * height).flat_map(|_| [color[0], color[1], color[2], 255]).collect();
        Picture { width, height, rgba }
    }

    #[test]
    fn the_timeline_repeats_and_drops_to_follow_the_clock() {
        let ms = Duration::from_millis;
        let mut timeline = Timeline::new(30);
        // The first frame goes out at once.
        assert_eq!(timeline.due(ms(0)), 1);
        assert_eq!(timeline.next_at(), Duration::from_nanos(33_333_333));
        assert_eq!(timeline.due(ms(20)), 0);
        assert_eq!(timeline.due(ms(34)), 1);
        // A late wake-up writes every frame it missed.
        assert_eq!(timeline.due(ms(1000)), 29);
        assert_eq!(timeline.emitted, 31);
        // Stopping at 2 s: 60 frames in all.
        assert_eq!(timeline.finish(ms(2000)), 29);
        assert_eq!(timeline.emitted, 60);
        // A recording stopped at once still has a frame.
        assert_eq!(Timeline::new(30).finish(ms(0)), 1);
        // Never fewer frames than already written.
        let mut timeline = Timeline::new(10);
        timeline.due(ms(1050));
        assert_eq!(timeline.finish(ms(1000)), 0);
        assert_eq!(timeline.emitted, 11);
    }

    #[test]
    fn sizes_fit_the_limits_and_are_even() {
        assert_eq!(fit_size(1170, 2532, MP4_MAX), (886, 1920));
        assert_eq!(fit_size(2532, 1170, MP4_MAX), (1920, 886));
        assert_eq!(fit_size(750, 1334, MP4_MAX), (750, 1334));
        assert_eq!(fit_size(101, 51, MP4_MAX), (100, 50));
        assert_eq!(fit_size(1170, 2532, GIF_MAX), (332, 720));
    }

    #[test]
    fn frames_the_screen_in_the_device_on_the_background() {
        let profile = DeviceProfile::from_option("iphone-se").unwrap();
        let [width, height] = profile.logical_size().map(|points| points as u32 * 2);
        let screen = frame(width, height, [10, 120, 200], 1);
        let mut options = RecordOptions::new("framed.mp4".into(), Some(profile));
        let picture = prepare(&screen, &options, None).unwrap();
        assert!(picture.width > width && picture.height > height, "{}x{}", picture.width, picture.height);
        assert_eq!((picture.width % 2, picture.height % 2), (0, 0));
        let at = |x: u32, y: u32| {
            let offset = ((y * picture.width + x) * 4) as usize;
            [picture.rgba[offset], picture.rgba[offset + 1], picture.rgba[offset + 2]]
        };
        assert_eq!(at(0, 0), BACKGROUND);
        assert_eq!(at(picture.width / 2, picture.height / 2), [10, 120, 200]);
        // A GIF shrinks the screen before drawing the device around it.
        options.path = "framed.gif".into();
        let small = prepare(&screen, &options, None).unwrap();
        assert!(small.width.max(small.height) <= GIF_MAX.0 && small.width.min(small.height) <= GIF_MAX.1);
        assert!(small.width.max(small.height) >= GIF_MAX.0 - 4, "{}x{}", small.width, small.height);
        let center = (((small.height / 2) * small.width + small.width / 2) * 4) as usize;
        assert_eq!(small.rgba[center..center + 3], [10, 120, 200]);
        // Later frames keep the first picture's size, even rotated.
        let turned = prepare(&frame(height, width, [10, 120, 200], 2), &options, Some((small.width, small.height))).unwrap();
        assert_eq!((turned.width, turned.height), (small.width, small.height));
    }

    #[test]
    fn converts_to_bt709_limited_range() {
        let mut yuv = Vec::new();
        rgba_to_i420(&solid(4, 2, [255, 255, 255]), &mut yuv);
        assert_eq!(yuv.len(), 12);
        assert!(yuv[..8].iter().all(|&y| y == 235), "{yuv:?}");
        assert!(yuv[8..].iter().all(|&c| c == 128), "{yuv:?}");
        rgba_to_i420(&solid(2, 2, [0, 0, 0]), &mut yuv);
        assert_eq!(yuv, [16, 16, 16, 16, 128, 128]);
        rgba_to_i420(&solid(2, 2, [255, 0, 0]), &mut yuv);
        assert_eq!(&yuv[..], &[63, 63, 63, 63, 102, 240]);
    }

    /// Decodes every sample of an MP4 this module wrote and returns the
    /// pictures as RGB.
    fn decode_mp4(data: &[u8]) -> Vec<(usize, usize, Vec<u8>)> {
        use openh264::{decoder::Decoder, formats::YUVSource};
        let stbl: &[&[u8; 4]] = &[b"moov", b"trak", b"mdia", b"minf", b"stbl"];
        let stsd = find(data, &[stbl, &[b"stsd"]].concat());
        // Skip the version, the entry count, the avc1 header, and its fixed
        // fields.
        let avcc = find(&stsd[4 + 4 + 8 + 78..], &[b"avcC"]);
        let sps_len = usize::from(u16::from_be_bytes([avcc[6], avcc[7]]));
        let sps = &avcc[8..8 + sps_len];
        let pps = &avcc[8 + sps_len + 3..];
        let stsz = find(data, &[stbl, &[b"stsz"]].concat());
        let stco = find(data, &[stbl, &[b"stco"]].concat());
        let count = u32_at(stsz, 8) as usize;
        let mut decoder = Decoder::new().unwrap();
        let mut annexb = Vec::new();
        for nal in [sps, pps] {
            annexb.extend_from_slice(&[0, 0, 0, 1]);
            annexb.extend_from_slice(nal);
        }
        let mut pictures = Vec::new();
        for index in 0..count {
            let size = u32_at(stsz, 12 + 4 * index) as usize;
            let offset = u32_at(stco, 8 + 4 * index) as usize;
            let mut sample = &data[offset..offset + size];
            while !sample.is_empty() {
                let len = u32_at(sample, 0) as usize;
                annexb.extend_from_slice(&[0, 0, 0, 1]);
                annexb.extend_from_slice(&sample[4..4 + len]);
                sample = &sample[4 + len..];
            }
            if let Some(yuv) = decoder.decode(&annexb).unwrap() {
                let (width, height) = yuv.dimensions();
                let mut rgb = vec![0; width * height * 3];
                yuv.write_rgb8(&mut rgb);
                pictures.push((width, height, rgb));
            }
            annexb.clear();
        }
        pictures
    }

    #[test]
    fn writes_a_playable_mp4() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.mp4");
        let (width, height, fps) = (64, 48, 10);
        let mut sink = Box::new(Mp4Sink::new(File::create(&path).unwrap(), width, height, fps).unwrap());
        let red = solid(width, height, [220, 30, 30]);
        let blue = solid(width, height, [30, 30, 220]);
        for index in 0..25 {
            let picture = if index < 12 { &red } else { &blue };
            sink.frame(picture, index == 0 || index == 12).unwrap();
        }
        sink.finish().unwrap();
        let data = std::fs::read(&path).unwrap();
        let top: Vec<_> = boxes(&data).iter().map(|(kind, _)| *kind).collect();
        assert_eq!(top, [*b"ftyp", *b"mdat", *b"moov"]);
        assert_eq!(&find(&data, &[b"ftyp"])[..4], b"isom");
        let mvhd = find(&data, &[b"moov", b"mvhd"]);
        assert_eq!(u32_at(mvhd, 20), 1000);
        assert_eq!(u64_at(mvhd, 24), 2500, "25 frames at 10 fps last 2.5 s");
        let mdhd = find(&data, &[b"moov", b"trak", b"mdia", b"mdhd"]);
        assert_eq!((u32_at(mdhd, 20), u64_at(mdhd, 24)), (10_000, 25_000));
        let tkhd = find(&data, &[b"moov", b"trak", b"tkhd"]);
        assert_eq!((u32_at(tkhd, 88) >> 16, u32_at(tkhd, 92) >> 16), (width, height));
        let stbl: &[&[u8; 4]] = &[b"moov", b"trak", b"mdia", b"minf", b"stbl"];
        let stts = find(&data, &[stbl, &[b"stts"]].concat());
        assert_eq!((u32_at(stts, 4), u32_at(stts, 8), u32_at(stts, 12)), (1, 25, 1000));
        let stsz = find(&data, &[stbl, &[b"stsz"]].concat());
        assert_eq!(u32_at(stsz, 8), 25);
        let stss = find(&data, &[stbl, &[b"stss"]].concat());
        assert_eq!(u32_at(stss, 8), 1, "the first frame is a key frame");
        let pictures = decode_mp4(&data);
        assert_eq!(pictures.len(), 25);
        let center = |(w, h, rgb): &(usize, usize, Vec<u8>)| {
            let at = ((h / 2) * w + w / 2) * 3;
            [rgb[at], rgb[at + 1], rgb[at + 2]]
        };
        let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(x, y)| x.abs_diff(y) < 24);
        assert!(near(center(&pictures[0]), [220, 30, 30]), "{:?}", center(&pictures[0]));
        assert!(near(center(&pictures[11]), [220, 30, 30]));
        assert!(near(center(&pictures[12]), [30, 30, 220]), "{:?}", center(&pictures[12]));
        assert!(near(center(&pictures[24]), [30, 30, 220]));
    }

    #[test]
    fn a_killed_recording_still_plays_up_to_its_last_second() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cut.mp4");
        let mut sink = Mp4Sink::new(File::create(&path).unwrap(), 32, 32, 5).unwrap();
        let gray = solid(32, 32, [128, 128, 128]);
        for index in 0..12 {
            sink.frame(&gray, index == 0).unwrap();
        }
        // Never finished: the last checkpoint, at 10 frames, holds.
        drop(sink);
        let data = std::fs::read(&path).unwrap();
        let stsz = find(&data, &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsz"]);
        assert_eq!(u32_at(stsz, 8), 10);
        assert_eq!(decode_mp4(&data).len(), 10);
    }

    #[test]
    fn writes_a_gif_with_the_pictures_durations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.gif");
        let mut sink = Box::new(GifSink::new(File::create(&path).unwrap(), 16, 8, 30).unwrap());
        let red = solid(16, 8, [255, 0, 0]);
        let green = solid(16, 8, [0, 255, 0]);
        // 1 s of red, then 0.5 s of green.
        for index in 0..45 {
            sink.frame(if index < 30 { &red } else { &green }, index == 0 || index == 30).unwrap();
        }
        sink.finish().unwrap();
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = decoder.read_info(File::open(&path).unwrap()).unwrap();
        let mut frames = Vec::new();
        while let Some(frame) = decoder.read_next_frame().unwrap() {
            frames.push((frame.delay, frame.buffer[..4].to_vec()));
        }
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].0, 100);
        assert_eq!(frames[1].0, 50);
        assert_eq!(frames[0].1[..3], [255, 0, 0]);
        assert_eq!(frames[1].1[..3], [0, 255, 0]);
    }

    fn frame(width: u32, height: u32, color: [u8; 3], number: u64) -> RenderedFrame {
        RenderedFrame {
            width,
            height,
            pixels: (0..width * height).flat_map(|_| [color[0], color[1], color[2], 255]).collect(),
            frame_number: number,
            draw_ops: 0,
            text_glyphs: 0,
        }
    }

    #[test]
    fn records_in_real_time_from_irregular_frames() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("live.mp4");
        assert!(stop().is_err());
        let mut options = RecordOptions::new(path.clone(), None);
        options.fps = 20;
        offer(&frame(8, 8, [0, 0, 0], 0)); // Not recording: ignored.
        start(options.clone(), Some(&frame(90, 60, [200, 0, 0], 1))).unwrap();
        assert!(is_recording());
        assert!(start(options, None).is_err());
        thread::sleep(Duration::from_millis(300));
        offer(&frame(90, 60, [0, 200, 0], 2));
        offer(&frame(90, 60, [0, 0, 200], 3));
        thread::sleep(Duration::from_millis(300));
        let summary = stop().unwrap();
        assert!(!is_recording());
        assert_eq!((summary.width, summary.height), (90, 60));
        // About 0.6 s at 20 fps.
        assert!((11..=14).contains(&summary.frames), "{summary:?}");
        assert_eq!(summary.seconds, summary.frames as f64 / 20.0);
        let data = std::fs::read(&path).unwrap();
        let pictures = decode_mp4(&data);
        assert_eq!(pictures.len() as u64, summary.frames);
        let center = |(w, h, rgb): &(usize, usize, Vec<u8>)| {
            let at = ((h / 2) * w + w / 2) * 3;
            [rgb[at], rgb[at + 1], rgb[at + 2]]
        };
        assert!(center(&pictures[0])[0] > 150);
        // The green frame was replaced before the encoder took it; blue
        // shows from about 0.3 s to the end.
        let last = center(pictures.last().unwrap());
        assert!(last[2] > 150 && last[0] < 60, "{last:?}");
        let blue_from = pictures.iter().position(|p| center(p)[2] > 150).unwrap();
        assert!((5..=8).contains(&blue_from), "{blue_from}");
    }

    #[test]
    fn a_recording_with_no_frames_fails_and_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let recorder = Recorder::start(RecordOptions::new(dir.path().join("none.mp4"), None)).unwrap();
        assert!(recorder.stop().unwrap_err().contains("no frame"));
        assert!(!dir.path().join("none.mp4").exists());
    }
}
