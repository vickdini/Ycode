use crate::{
    simulator_arm64::{Opcode, OpcodeCache},
    simulator_bitmap::{Bitmap, MAX_BITMAP_BYTES},
    simulator_canvas::{
        self, Affine2D, BitmapOptions, DrawStyle, FillRule, Gradient, GradientGeometry, Path2D,
        Rect, RenderedFrame, RgbaColor, RoundRect, SoftwareCanvas, TileMode,
    },
    simulator_darwin::{
        self, FoundationState, GuestFdKind, GuestHeap, GuestVfs, KEVENT_BYTES,
        NotificationObserver, RUNE_LOCALE_SIZE, SYNTHETIC_STRING_GLOBALS, SyntheticClass,
        SyntheticObjectKind,
    },
    simulator_exports, simulator_json, simulator_nib, simulator_rebase, simulator_strings,
    simulator_swift::{SWIFT_CONTINUATION_RETURN, SWIFT_DATA_BASE, SwiftCall, SwiftHost, SwiftState},
    simulator_threads::{
        Flags, GuestThread, MAX_GUEST_THREADS, QsortFrame, RunLoopRecord, SyncState,
        THREAD_STACK_SIZE, THREAD_STACK_STRIDE, TIME_SLICE_STEPS, ThreadState,
    },
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    path::{Component, Path, PathBuf},
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

const CPU_TYPE_ARM64: u32 = 0x0100_000c;
const PLATFORM_IOS_SIMULATOR: u32 = 7;
const LC_SYMTAB: u32 = 2;
const LC_DYSYMTAB: u32 = 0xb;
const S_SYMBOL_STUBS: u32 = 8;
const S_MOD_INIT_FUNC_POINTERS: u32 = 9;
const S_NON_LAZY_SYMBOL_POINTERS: u32 = 6;
const S_LAZY_SYMBOL_POINTERS: u32 = 7;
const LC_SEGMENT_64: u32 = 0x19;
const LC_BUILD_VERSION: u32 = 0x32;
const LC_DYLD_INFO: u32 = 0x22;
const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;
const LC_RPATH: u32 = 0x8000_001c;
const MH_EXECUTE: u32 = 2;
const MH_DYLIB: u32 = 6;
const LC_MAIN: u32 = 0x8000_0028;
const MAX_STEPS: u64 = 20_000_000;
const MAX_APP_STEPS: u64 = 10_000_000_000;
#[cfg(test)]
const TEST_MAX_STEPS: u64 = 200_000;
const STACK_SIZE: usize = THREAD_STACK_SIZE;
const STACK_TOP: u64 = 0x7000_0000_0000;
const STACK_GUARD_ADDRESS: u64 = STACK_TOP + 0x1000;
const LOG_HANDLE_BASE: u64 = STACK_GUARD_ADDRESS + 8;
const MAX_LOG_HANDLES: usize = 64;
const GUEST_ARGV: u64 = LOG_HANDLE_BASE + MAX_LOG_HANDLES as u64 * 8;
const GUEST_ARGV_SIZE: usize = 1024;
const GUEST_HOME: u64 = GUEST_ARGV + GUEST_ARGV_SIZE as u64;
const GUEST_HOME_PATH: &[u8] = b"/home/ycode\0";
const STRING_BASE: u64 = GUEST_HOME + 64;
const STRING_SLOT_BYTES: u64 = 4096;
const MAX_GUEST_STRINGS: usize = 4096;
const GUEST_OBJECT_BASE: u64 = STRING_BASE + STRING_SLOT_BYTES * MAX_GUEST_STRINGS as u64;
const MAX_GUEST_OBJECT_BYTES: usize = 1024 * 1024;
const GUEST_MAIN_THREAD: u64 = GUEST_OBJECT_BASE + MAX_GUEST_OBJECT_BYTES as u64;
const GUEST_DEFAULT_RUNE_LOCALE: u64 = GUEST_MAIN_THREAD + (MAX_GUEST_THREADS as u64 * 8) + 16;
const GUEST_SYNTHETIC_CLASS_BASE: u64 =
    (GUEST_DEFAULT_RUNE_LOCALE + RUNE_LOCALE_SIZE as u64 + 0xfff) & !0xfff;
const GUEST_SYNTHETIC_GLOBAL_BASE: u64 = GUEST_SYNTHETIC_CLASS_BASE + 0x1000;
const GUEST_SYNTHETIC_OBJECT_BASE: u64 = GUEST_SYNTHETIC_GLOBAL_BASE + 0x1000;
const GUEST_SEMAPHORE_BASE: u64 =
    GUEST_SYNTHETIC_OBJECT_BASE + (simulator_darwin::MAX_SYNTHETIC_OBJECTS + 1) * 16;
const GUEST_HEAP_BASE: u64 = GUEST_SEMAPHORE_BASE + 0x10000;
const GUEST_HEAP_SIZE: usize = 128 * 1024 * 1024;
const GUEST_MMAP_BASE: u64 = 0x2000_0000_0000;
const GUEST_MMAP_LIMIT: usize = 256 * 1024 * 1024;
const RESERVED_END: u64 = GUEST_HEAP_BASE + GUEST_HEAP_SIZE as u64;
const DELEGATE_INIT_RETURN: u64 = u64::MAX - 1;
const DELEGATE_DID_FINISH_LAUNCHING_RETURN: u64 = u64::MAX - 2;
const HOST_CONTINUATION_RETURN: u64 = u64::MAX - 3;
const STORYBOARD_INIT_CODER_RETURN: u64 = u64::MAX - 4;
const STORYBOARD_VIEW_INIT_RETURN: u64 = u64::MAX - 5;
const THREAD_EXIT_RETURN: u64 = u64::MAX - 6;
const QSORT_COMPARE_RETURN: u64 = u64::MAX - 7;
const CF_ARRAY_CALLBACK_RETURN: u64 = u64::MAX - 8;
const BLOCK_HELPER_RETURN: u64 = u64::MAX - 9;
const ROOT_VIEW_LIFECYCLE_RETURN: u64 = u64::MAX - 10;
const MAIN_EVENT_LOOP_RETURN: u64 = u64::MAX - 11;
const DISPATCH_BLOCK_RETURN: u64 = u64::MAX - 12;
const FLUTTER_BUILD_DL_RETURN: u64 = u64::MAX - 13;
const FLUTTER_DISPATCH_DL_RETURN: u64 = u64::MAX - 14;
const FLUTTER_NESTED_DL_RETURN: u64 = u64::MAX - 15;
const FLUTTER_DISPATCH_PATH_RETURN: u64 = u64::MAX - 16;
const FLUTTER_IMAGE_DECODE_RETURN: u64 = u64::MAX - 17;
const STORYBOARD_AWAKE_RETURN: u64 = u64::MAX - 18;
const DELEGATE_WINDOW_RETURN: u64 = u64::MAX - 19;
const DL_OP_TRAP_COUNT: u64 = 54;
const DL_OP_TRAP_BASE: u64 = u64::MAX - 512;
const DL_PATH_TRAP_COUNT: u64 = 12;
const DL_PATH_TRAP_BASE: u64 = u64::MAX - 768;
const DL_IMAGE_TRAP_COUNT: u64 = 14;
const DL_IMAGE_TRAP_BASE: u64 = u64::MAX - 1024;
const SENTINEL_PC_MIN: u64 = DL_IMAGE_TRAP_BASE;
const BLOCK_NEEDS_FREE: u32 = 1 << 24;
const BLOCK_HAS_COPY_DISPOSE: u32 = 1 << 25;
const DEFAULT_LOCALE: &[u8] = b"en_US";
const DEFAULT_LANGUAGE: &[u8] = b"en-US";
const SCREEN_FPS: u64 = 60;
const ROOT_VIEW_LIFECYCLE: &[&[u8]] = &[
    b"loadView",
    b"viewDidLoad",
    b"viewWillAppear:",
    b"viewWillLayoutSubviews",
    b"viewDidLayoutSubviews",
    b"viewDidAppear:",
];
const STACK_GUARD_VALUE: u64 = 0x2e64_09d1_3bfa_a900;
const STACK_BASE: u64 = STACK_TOP - (MAX_GUEST_THREADS as u64 * THREAD_STACK_STRIDE);
const MAX_DATA_BYTES: usize = 128 * 1024 * 1024;
const HOST_RETURN: u64 = u64::MAX;

struct DataSegment<'a> {
    address: u64,
    bytes: &'a [u8],
    size: usize,
    writable: bool,
    command: &'a [u8],
}

#[derive(Clone, Copy, Debug)]
pub enum TouchEvent {
    Began { x: f64, y: f64 },
    Moved { x: f64, y: f64 },
    Ended { x: f64, y: f64 },
    Cancelled { x: f64, y: f64 },
}

#[derive(Clone, Debug)]
pub enum TextInputEvent {
    Insert(String),
    DeleteBackward,
}

#[derive(Clone, Debug)]
pub enum SimulatorCommand {
    Touch(TouchEvent),
    Text(TextInputEvent),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceProfile {
    #[default]
    StandardPhone,
    IphoneSe,
}

impl DeviceProfile {
    pub const ALL: [Self; 2] = [Self::StandardPhone, Self::IphoneSe];

    pub fn from_env() -> Result<Self, String> {
        match std::env::var_os("YCODE_DEVICE_PROFILE").as_deref() {
            None => Ok(Self::default()),
            Some(value) if value == "iphone" => Ok(Self::StandardPhone),
            Some(value) if value == "iphone-se" => Ok(Self::IphoneSe),
            Some(value) => Err(format!(
                "Unknown YCODE_DEVICE_PROFILE {value:?}. Use iphone or iphone-se."
            )),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::StandardPhone => "iPhone (390 × 844)",
            Self::IphoneSe => "iPhone SE (3rd generation)",
        }
    }

    pub fn logical_size(self) -> [f64; 2] {
        match self {
            Self::StandardPhone => [390.0, 844.0],
            Self::IphoneSe => [375.0, 667.0],
        }
    }

    fn display_scale(self) -> f64 {
        match self {
            Self::StandardPhone => 3.0,
            Self::IphoneSe => 2.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct FlutterHooks {
    surface_frame_submit: Option<u64>,
    surface_frame_build_dl: Option<u64>,
    display_list_dispatch: Option<u64>,
    dl_path_dispatch: Option<u64>,
    trace_notify_created: Option<u64>,
    trace_ios_surface_create: Option<u64>,
    trace_noop_gpu_surface: Option<u64>,
    trace_animator_begin_frame: Option<u64>,
    trace_animator_render: Option<u64>,
    trace_rasterizer_draw: Option<u64>,
    gradient_vtables: [Option<u64>; 3],
    image_decode: Option<u64>,
    single_frame_callback: Option<u64>,
}

impl FlutterHooks {
    fn is_ready(&self) -> bool {
        self.surface_frame_submit.is_some()
            && self.surface_frame_build_dl.is_some()
            && self.display_list_dispatch.is_some()
    }
}

enum PendingPathAction {
    DrawPath,
    DrawShadow {
        color: RgbaColor,
        elevation: f32,
        dpr: f32,
    },
    ClipPath {
        is_difference: bool,
    },
}

struct PendingPathOp {
    saved_lr: u64,
    action: PendingPathAction,
}

struct FlutterFrameCapture {
    frame_ptr: u64,
    out_slot: u64,
    width: u32,
    height: u32,
    saved_sp: u64,
    saved_registers: [u64; 32],
    saved_vectors: [[u8; 16]; 32],
    saved_flags: Flags,
    canvas: Option<SoftwareCanvas>,
    nested_dl_lrs: Vec<u64>,
    current_path: Path2D,
    pending_path: Option<PendingPathOp>,
}

struct InteractiveIo<'a> {
    commands: Option<&'a mpsc::Receiver<SimulatorCommand>>,
    cancelled: Option<&'a AtomicBool>,
    device_profile: DeviceProfile,
    on_frame: Box<dyn FnMut(RenderedFrame, bool) -> bool + 'a>,
    pending_taps: VecDeque<TouchEvent>,
    pending_text: VecDeque<TextInputEvent>,
}

fn parse_touch_point(point: &str) -> Option<(f64, f64)> {
    let (x, y) = point.split_once(',')?;
    let (x, y) = (x.trim().parse::<f64>().ok()?, y.trim().parse::<f64>().ok()?);
    (x.is_finite() && y.is_finite()).then_some((x, y))
}

fn queue_drag(spec: &str, events: &mut VecDeque<TouchEvent>) -> Result<(), String> {
    let points = spec
        .split(';')
        .map(parse_touch_point)
        .collect::<Option<Vec<_>>>()
        .filter(|points| points.len() >= 2)
        .ok_or("YCODE_DRAG needs at least two finite x,y points separated by semicolons.")?;
    let (x, y) = points[0];
    events.push_back(TouchEvent::Began { x, y });
    for &(x, y) in &points[1..] {
        events.push_back(TouchEvent::Moved { x, y });
    }
    let (x, y) = *points.last().unwrap();
    events.push_back(TouchEvent::Ended { x, y });
    Ok(())
}

struct Executable<'a> {
    text: &'a [u8],
    text_base: u64,
    entry: u64,
    imports: BTreeMap<u64, &'a str>,
    data: Vec<DataSegment<'a>>,
    pointer_imports: BTreeMap<u64, &'a str>,
    exports: &'a [u8],
    rebases: Vec<u64>,
    rpaths: Vec<&'a str>,
    dependencies: Vec<&'a str>,
    binding_ordinals: BTreeMap<u64, usize>,
    flutter_hooks: FlutterHooks,
}

pub fn run(path: &Path, screenshot_png: Option<&Path>) -> Result<ExitCode, String> {
    let timing = std::env::var_os("YCODE_TIMINGS").map(|_| std::time::Instant::now());
    let executable = bundle_executable(path)?;
    let image = fs::read(&executable)
        .map_err(|error| format!("Could not read {}: {error}", executable.display()))?;
    let loaded = load_executable(&image)?;
    let is_app_bundle = path.is_dir();
    let mut rendered: Option<RenderedFrame> = None;
    let tap_spec = std::env::var("YCODE_TAP").ok();
    let drag_spec = std::env::var("YCODE_DRAG").ok();
    let text_spec = std::env::var("YCODE_TEXT").ok().filter(|s| !s.is_empty());
    let screenshot_path = std::env::var("YCODE_SCREENSHOT_PPM").ok();
    let frame1_screenshot_path = std::env::var("YCODE_SCREENSHOT_FRAME1_PPM").ok();
    let mut target_frames = 1;
    let mut queued_taps = VecDeque::new();
    let mut queued_text = VecDeque::new();
    let mut tap_count = 0_u64;
    if let Some(spec) = tap_spec {
        for pair in spec.split(';') {
            if let Some((x, y)) = parse_touch_point(pair) {
                queued_taps.push_back(TouchEvent::Began { x, y });
                queued_taps.push_back(TouchEvent::Ended { x, y });
                tap_count += 1;
            }
        }
        if tap_count > 0 {
            target_frames = 1 + tap_count;
        }
    }
    if let Some(spec) = &drag_spec {
        queue_drag(spec, &mut queued_taps)?;
        target_frames += 1;
    }
    if let Some(spec) = &text_spec {
        queued_text.push_back(TextInputEvent::Insert(spec.clone()));
        target_frames += 1;
    }
    if let Some(override_frames) = std::env::var("YCODE_TARGET_FRAMES")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|&value| value > 0)
    {
        target_frames = override_frames;
    }
    let step_limit = if is_app_bundle {
        std::env::var("YCODE_MAX_STEPS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|&value| value > 0)
            .unwrap_or(MAX_APP_STEPS)
    } else {
        MAX_STEPS
    };
    let value = if is_app_bundle {
        let mut io = InteractiveIo {
            commands: None,
            cancelled: None,
            device_profile: DeviceProfile::from_env()?,
            on_frame: Box::new(|frame, input_complete| {
                if let Some(started) = timing {
                    println!(
                        "Ycode timing frame={} elapsed_ms={}",
                        frame.frame_number,
                        started.elapsed().as_millis()
                    );
                }
                if frame.frame_number == 1
                    && let Some(out) = &frame1_screenshot_path
                {
                    let _ = fs::write(out, frame.to_ppm());
                }
                let done = frame.frame_number >= target_frames
                    && ((drag_spec.is_none() && text_spec.is_none()) || input_complete);
                rendered = Some(frame);
                done
            }),
            pending_taps: queued_taps,
            pending_text: queued_text,
        };
        execute_with_io(
            &loaded,
            [1, GUEST_ARGV],
            call_import,
            Some(&executable),
            step_limit,
            Some(&mut io),
        )?
    } else {
        execute_with_limit(
            &loaded,
            [1, GUEST_ARGV],
            call_import,
            Some(&executable),
            step_limit,
        )?
    };
    if let Some(frame) = rendered {
        if let Some(out) = screenshot_path {
            fs::write(&out, frame.to_ppm())
                .map_err(|error| format!("Could not write screenshot {out}: {error}"))?;
        }
        if let Some(out) = screenshot_png {
            frame.save_png(out)?;
        }
        println!(
            "Simulator rendered frame {} ({}x{}, {} draw ops, {} glyphs, {} colors)",
            frame.frame_number,
            frame.width,
            frame.height,
            frame.draw_ops,
            frame.text_glyphs,
            frame.distinct_rgb_count(16),
        );
    } else {
        if screenshot_png.is_some() {
            return Err("The simulator did not render a frame to capture.".into());
        }
        println!("Simulator entry point returned {value}");
    }
    Ok(ExitCode::SUCCESS)
}

/// Runs an iOS `.app` bundle interactively, streaming rendered RGBA frames over
/// `frames` and consuming input from `commands`.
pub fn run_app_with_channels(
    path: &Path,
    commands: mpsc::Receiver<SimulatorCommand>,
    frames: mpsc::Sender<RenderedFrame>,
    cancelled: &AtomicBool,
    device_profile: DeviceProfile,
) -> Result<(), String> {
    let executable = bundle_executable(path)?;
    let image = fs::read(&executable)
        .map_err(|error| format!("Could not read {}: {error}", executable.display()))?;
    let loaded = load_executable(&image)?;
    let mut io = InteractiveIo {
        commands: Some(&commands),
        cancelled: Some(cancelled),
        device_profile,
        on_frame: Box::new(move |frame, _| frames.send(frame).is_err()),
        pending_taps: VecDeque::new(),
        pending_text: VecDeque::new(),
    };
    let _ = execute_with_io(
        &loaded,
        [1, GUEST_ARGV],
        call_import,
        Some(&executable),
        u64::MAX / 2,
        Some(&mut io),
    )?;
    Ok(())
}

/// Runs an iOS `.app` bundle headlessly, optionally injecting logical-point taps
/// between frames, and returns every captured `RenderedFrame`.
#[allow(dead_code)]
pub fn run_app_capture_frames(
    path: &Path,
    taps: &[(f64, f64)],
    max_steps: Option<u64>,
) -> Result<Vec<RenderedFrame>, String> {
    let executable = bundle_executable(path)?;
    let image = fs::read(&executable)
        .map_err(|error| format!("Could not read {}: {error}", executable.display()))?;
    let loaded = load_executable(&image)?;
    let mut captured = Vec::new();
    let mut pending_taps = VecDeque::new();
    for &(x, y) in taps {
        pending_taps.push_back(TouchEvent::Began { x, y });
        pending_taps.push_back(TouchEvent::Ended { x, y });
    }
    let target_frames = 1 + taps.len() as u64;
    {
        let mut io = InteractiveIo {
            commands: None,
            cancelled: None,
            device_profile: DeviceProfile::default(),
            on_frame: Box::new(|frame, _| {
                let done = frame.frame_number >= target_frames;
                captured.push(frame);
                done
            }),
            pending_taps,
            pending_text: VecDeque::new(),
        };
        let _ = execute_with_io(
            &loaded,
            [1, GUEST_ARGV],
            call_import,
            Some(&executable),
            max_steps.unwrap_or(MAX_APP_STEPS),
            Some(&mut io),
        )?;
    }
    Ok(captured)
}

fn bundle_executable(path: &Path) -> Result<PathBuf, String> {
    if !path.is_dir() {
        return Ok(path.to_path_buf());
    }
    let root =
        fs::canonicalize(path).map_err(|error| format!("Could not resolve app bundle: {error}"))?;
    let plist = plist::Value::from_file(root.join("Info.plist"))
        .map_err(|error| format!("Could not read app bundle Info.plist: {error}"))?;
    let name = plist
        .as_dictionary()
        .and_then(|fields| fields.get("CFBundleExecutable"))
        .and_then(plist::Value::as_string)
        .ok_or("App bundle Info.plist is missing CFBundleExecutable.")?;
    let mut components = Path::new(name).components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return Err("App bundle CFBundleExecutable must be a filename.".into());
    }
    let binary = fs::canonicalize(root.join(name))
        .map_err(|error| format!("Could not resolve app bundle executable {name}: {error}"))?;
    if !binary.starts_with(&root) {
        return Err("App executable resolves outside its bundle.".into());
    }
    Ok(binary)
}

fn resolve_guest_library(
    executable: &Path,
    rpaths: &[&str],
    requested: &str,
) -> Result<PathBuf, String> {
    let path = fs::canonicalize(executable)
        .map_err(|error| format!("Could not resolve guest executable: {error}"))?;
    let root = path
        .parent()
        .ok_or("Guest executable has no parent directory.")?;
    let relative = |path: &str| -> Option<PathBuf> {
        if path.is_empty() || path.contains('\\') {
            return None;
        }
        let mut out = PathBuf::new();
        for part in path.split('/') {
            if part.is_empty() || part == "." || part == ".." || part.contains(':') {
                return None;
            }
            out.push(part);
        }
        Some(out)
    };
    let local = |path: &str| -> Option<PathBuf> {
        if matches!(path, "@executable_path" | "@loader_path") {
            return Some(root.to_path_buf());
        }
        let suffix = path
            .strip_prefix("@executable_path/")
            .or_else(|| path.strip_prefix("@loader_path/"))?;
        Some(root.join(relative(suffix)?))
    };
    let candidates: Vec<_> = if let Some(suffix) = requested.strip_prefix("@rpath/") {
        let suffix = relative(suffix).ok_or("Invalid relative guest library path.")?;
        rpaths
            .iter()
            .filter_map(|search| local(search))
            .map(|base| base.join(&suffix))
            .collect()
    } else {
        local(requested).into_iter().collect()
    };
    for candidate in candidates {
        if let Ok(candidate) = fs::canonicalize(candidate)
            && candidate.starts_with(root)
            && candidate.is_file()
        {
            return Ok(candidate);
        }
    }
    Err(format!(
        "Guest library not found inside the executable directory: {requested}."
    ))
}

fn arm64_slice(image: &[u8]) -> Result<&[u8], String> {
    let magic = u32_at(image, 0)?.swap_bytes();
    let width = match magic {
        0xcafe_babe => 20,
        0xcafe_babf => 32,
        _ => return Ok(image),
    };
    let entries = table(image, 8, u32_at(image, 4)?.swap_bytes(), width)?;
    for entry in entries.chunks(width) {
        if u32_at(entry, 0)?.swap_bytes() != CPU_TYPE_ARM64 {
            continue;
        }
        let (offset, size) = if width == 20 {
            (
                u64::from(u32_at(entry, 8)?.swap_bytes()),
                u64::from(u32_at(entry, 12)?.swap_bytes()),
            )
        } else {
            (
                u64_at(entry, 8)?.swap_bytes(),
                u64_at(entry, 16)?.swap_bytes(),
            )
        };
        let offset =
            usize::try_from(offset).map_err(|_| "Universal Mach-O slice offset is too large.")?;
        let size =
            usize::try_from(size).map_err(|_| "Universal Mach-O slice size is too large.")?;
        if offset < 8 + entries.len() {
            return Err("Universal Mach-O slice overlaps its architecture table.".into());
        }
        let slice = range(image, offset, size)?;
        // A universal entry may advertise ARM64 while containing a different architecture.
        if u32_at(slice, 0)? != 0xfeed_facf || u32_at(slice, 4)? != CPU_TYPE_ARM64 {
            return Err("Universal Mach-O ARM64 entry does not contain an ARM64 image.".into());
        }
        return Ok(slice);
    }
    Err("Universal Mach-O has no ARM64 slice.".into())
}

fn load_executable(image: &[u8]) -> Result<Executable<'_>, String> {
    load_image(image, MH_EXECUTE)
}

fn load_image(image: &[u8], file_type: u32) -> Result<Executable<'_>, String> {
    let image = arm64_slice(image)?;
    if u32_at(image, 0)? != 0xfeed_facf
        || u32_at(image, 4)? != CPU_TYPE_ARM64
        || u32_at(image, 12)? != file_type
    {
        return Err(format!("Expected ARM64 Mach-O file type {file_type}."));
    }

    let command_count = u32_at(image, 16)?;
    let command_bytes = u32_at(image, 20)? as usize;
    let commands = range(image, 32, command_bytes)?;
    let mut offset = 0;
    let mut ios_simulator = false;
    let mut entry = None;
    let mut text = None;
    let mut data = Vec::new();
    let mut symbols = None;
    let mut dynamic_symbols = None;
    let mut segments = Vec::new();
    let mut rebase_stream = &image[..0];
    let mut bind_stream = &image[..0];
    let mut legacy_exports = &image[..0];
    let mut exports = None;
    let mut rpaths = Vec::new();
    let mut dependencies = Vec::new();

    for _ in 0..command_count {
        let header = range(commands, offset, 8)?;
        let size = u32_at(header, 4)? as usize;
        if size < 8 || !size.is_multiple_of(8) {
            return Err("Invalid Mach-O load command size.".into());
        }
        let command = range(commands, offset, size)?;
        offset += size;
        let kind = u32_at(header, 0)?;
        if kind == LC_SEGMENT_64 {
            segments.push((u64_at(command, 24)?, u64_at(command, 32)?));
        }
        match kind {
            LC_BUILD_VERSION => ios_simulator = u32_at(command, 8)? == PLATFORM_IOS_SIMULATOR,
            LC_SYMTAB => symbols = Some(command),
            LC_DYSYMTAB => dynamic_symbols = Some(command),
            LC_DYLD_INFO | LC_DYLD_INFO_ONLY => {
                rebase_stream = range(
                    image,
                    u32_at(command, 8)? as usize,
                    u32_at(command, 12)? as usize,
                )?;
                bind_stream = range(
                    image,
                    u32_at(command, 16)? as usize,
                    u32_at(command, 20)? as usize,
                )?;
                legacy_exports = range(
                    image,
                    u32_at(command, 40)? as usize,
                    u32_at(command, 44)? as usize,
                )?;
            }
            LC_DYLD_EXPORTS_TRIE => {
                exports = Some(range(
                    image,
                    u32_at(command, 8)? as usize,
                    u32_at(command, 12)? as usize,
                )?);
            }
            // LC_LOAD_DYLIB, LC_LOAD_WEAK_DYLIB, LC_REEXPORT_DYLIB,
            // LC_LAZY_LOAD_DYLIB, and LC_LOAD_UPWARD_DYLIB carry ordinals.
            0x0c | 0x8000_0018 | 0x8000_001f | 0x20 | 0x8000_0023 => {
                let offset = u32_at(command, 8)? as usize;
                let name = command
                    .get(offset..)
                    .filter(|_| offset >= 24)
                    .and_then(|bytes| bytes.split_inclusive(|byte| *byte == 0).next())
                    .and_then(|bytes| bytes.strip_suffix(&[0]))
                    .ok_or("Invalid Mach-O dependency name.")?;
                dependencies.push(
                    std::str::from_utf8(name).map_err(|_| "Non-UTF-8 Mach-O dependency name.")?,
                );
            }
            LC_RPATH => {
                let offset = u32_at(command, 8)? as usize;
                let path = command
                    .get(offset..)
                    .filter(|_| offset >= 12)
                    .and_then(|bytes| bytes.split_inclusive(|byte| *byte == 0).next())
                    .and_then(|path| path.strip_suffix(&[0]))
                    .ok_or("Invalid Mach-O runtime search path.")?;
                rpaths.push(
                    std::str::from_utf8(path)
                        .map_err(|_| "Non-UTF-8 Mach-O runtime search path.")?,
                );
            }
            LC_MAIN => entry = Some(usize_at(command, 8)?),
            LC_SEGMENT_64 if range(command, 8, 16)? == b"__TEXT\0\0\0\0\0\0\0\0\0\0" => {
                let file_offset = usize_at(command, 40)?;
                let file_size = usize_at(command, 48)?;
                if u32_at(command, 60)? & 4 == 0 {
                    return Err("Mach-O __TEXT segment lacks execute permission.".into());
                }
                let address = u64_at(command, 24)?;
                text = Some((
                    file_offset,
                    address,
                    range(image, file_offset, file_size)?,
                    command,
                ));
            }
            LC_SEGMENT_64 => {
                let permissions = u32_at(command, 60)?;
                let size = usize_at(command, 32)?;
                if permissions & 1 == 0 || size == 0 {
                    continue;
                }
                let offset = usize_at(command, 40)?;
                let file_size = usize_at(command, 48)?;
                if file_size > size {
                    return Err("Mach-O segment file data exceeds its virtual size.".into());
                }
                let bytes = range(image, offset, file_size)?;
                data.push(DataSegment {
                    address: u64_at(command, 24)?,
                    bytes,
                    size,
                    writable: permissions & 2 != 0,
                    command,
                });
            }
            _ => {}
        }
    }
    if offset != command_bytes || !ios_simulator {
        return Err("Expected a valid Mach-O load table for the iOS simulator platform.".into());
    }
    let (text_offset, text_base, text, text_command) =
        text.ok_or("Missing Mach-O __TEXT segment.")?;
    let entry = if file_type == MH_EXECUTE {
        let entry = entry
            .and_then(|entry| entry.checked_sub(text_offset))
            .filter(|offset| *offset % 4 == 0)
            .ok_or("Missing or invalid Mach-O entry point.")?;
        range(text, entry, 4)?;
        entry
    } else {
        0
    };
    let text_end = text_base
        .checked_add(text.len() as u64)
        .ok_or("Mach-O __TEXT address overflow.")?;
    if text_base < RESERVED_END && text_end > STACK_BASE {
        return Err("Mach-O __TEXT overlaps the guest stack.".into());
    }
    data.sort_unstable_by_key(|segment| segment.address);
    let mut previous_end = 0;
    let mut remaining = MAX_DATA_BYTES;
    for segment in &data {
        let end = segment
            .address
            .checked_add(segment.size as u64)
            .ok_or("Mach-O segment address overflow.")?;
        if segment.address < previous_end
            || (segment.address < text_end && end > text_base)
            || (segment.address < RESERVED_END && end > STACK_BASE)
        {
            return Err("Overlapping Mach-O guest memory mappings.".into());
        }
        previous_end = end;
        remaining = remaining
            .checked_sub(segment.size)
            .ok_or("Mach-O data mappings exceed the simulator memory budget.")?;
    }
    let mut pointer_imports = BTreeMap::new();
    for segment in &data {
        for (slot, name) in load_imports(
            image,
            segment.command,
            symbols,
            dynamic_symbols,
            segment.address,
            segment.size,
            false,
        )? {
            pointer_imports.insert(slot, name);
        }
    }
    let mut binding_ordinals = BTreeMap::new();
    for (slot, name, ordinal) in simulator_rebase::bindings(bind_stream, &segments)? {
        if ordinal > 0 {
            let index =
                usize::try_from(ordinal - 1).map_err(|_| "Invalid Mach-O dependency ordinal.")?;
            if index >= dependencies.len() {
                return Err(format!(
                    "Mach-O binding {name} refers to a missing dependency ordinal {ordinal}."
                ));
            }
            binding_ordinals.insert(slot, index);
        }
        if let Some(old) = pointer_imports.insert(slot, name)
            && old != name
        {
            return Err(format!("Conflicting Mach-O pointer bindings at {slot:#x}."));
        }
    }
    let flutter_hooks = scan_flutter_hooks(image, symbols)?;
    Ok(Executable {
        text,
        pointer_imports,
        exports: exports.unwrap_or(legacy_exports),
        rebases: simulator_rebase::locations(rebase_stream, &segments)?,
        rpaths,
        dependencies,
        binding_ordinals,
        flutter_hooks,
        text_base,
        entry: text_base + entry as u64,
        data,
        imports: load_imports(
            image,
            text_command,
            symbols,
            dynamic_symbols,
            text_base,
            text.len(),
            true,
        )?,
    })
}

fn scan_flutter_hooks(image: &[u8], symbols: Option<&[u8]>) -> Result<FlutterHooks, String> {
    let mut hooks = FlutterHooks::default();
    let Some(symtab) = symbols else {
        return Ok(hooks);
    };
    let entries = table(image, u32_at(symtab, 8)? as usize, u32_at(symtab, 12)?, 16)?;
    let strings = range(
        image,
        u32_at(symtab, 16)? as usize,
        u32_at(symtab, 20)? as usize,
    )?;
    for entry in entries.as_chunks::<16>().0 {
        let n_type = entry[4];
        // Defined section symbol (N_SECT = 0x0e, non-STAB).
        if n_type & 0xe0 != 0 || (n_type & 0x0e) != 0x0e {
            continue;
        }
        let name_start = u32_at(entry, 0)? as usize;
        let Some(rest) = strings.get(name_start..) else {
            continue;
        };
        if !rest.starts_with(b"__ZN") && !rest.starts_with(b"__ZTVN7flutter2") {
            continue;
        }
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let name = &rest[..end];
        let value = u64_at(entry, 8)?;
        match name {
            b"__ZN7flutter12SurfaceFrame6SubmitEv" => hooks.surface_frame_submit = Some(value),
            b"__ZN7flutter12SurfaceFrame16BuildDisplayListEv" => {
                hooks.surface_frame_build_dl = Some(value)
            }
            b"__ZNK7flutter11DisplayList8DispatchERNS_12DlOpReceiverE" => {
                hooks.display_list_dispatch = Some(value)
            }
            b"__ZNK7flutter6DlPath8DispatchERNS_14DlPathReceiverE" => {
                hooks.dl_path_dispatch = Some(value)
            }
            b"__ZN7flutter12PlatformView13NotifyCreatedEv" => {
                hooks.trace_notify_created = Some(value)
            }
            b"__ZN7flutter10IOSSurface6CreateENSt3_fl10shared_ptrINS_10IOSContextEEEP7CALayer" => {
                hooks.trace_ios_surface_create = Some(value)
            }
            b"__ZN7flutter14IOSSurfaceNoop16CreateGPUSurfaceEv" => {
                hooks.trace_noop_gpu_surface = Some(value)
            }
            b"__ZN7flutter8Animator10BeginFrameENSt3_fl10unique_ptrINS_20FrameTimingsRecorderENS1_14default_deleteIS3_EEEE" => {
                hooks.trace_animator_begin_frame = Some(value)
            }
            b"__ZN7flutter8Animator6RenderExNSt3_fl10unique_ptrINS_9LayerTreeENS1_14default_deleteIS3_EEEEf" => {
                hooks.trace_animator_render = Some(value)
            }
            b"__ZN7flutter10Rasterizer4DrawERKNSt3_fl10shared_ptrINS_8PipelineINS_9FrameItemEEEEE" => {
                hooks.trace_rasterizer_draw = Some(value)
            }
            // The Itanium ABI stores the offset-to-top and RTTI before the
            // address point stored in each of these objects.
            b"__ZTVN7flutter27DlLinearGradientColorSourceE" => {
                hooks.gradient_vtables[0] = value.checked_add(16)
            }
            b"__ZTVN7flutter27DlRadialGradientColorSourceE" => {
                hooks.gradient_vtables[1] = value.checked_add(16)
            }
            b"__ZTVN7flutter26DlSweepGradientColorSourceE" => {
                hooks.gradient_vtables[2] = value.checked_add(16)
            }
            b"__ZN7flutter20ImageDecoderImpeller6DecodeEN3fml6RefPtrINS_15ImageDescriptorEEEjjRKNSt3_fl8functionIFv5sk_spINS_7DlImageEENS5_12basic_stringIcNS5_11char_traitsIcEENS5_9allocatorIcEEEEEEE" => {
                hooks.image_decode = Some(value)
            }
            b"__ZNSt3_fl10__function6__funcIZN7flutter16SingleFrameCodec12getNextFrameEP12_Dart_HandleE3$_0NS_9allocatorIS6_EEFv5sk_spINS2_7DlImageEENS_12basic_stringIcNS_11char_traitsIcEENS7_IcEEEEEEclEOSB_OSG_" => {
                hooks.single_frame_callback = Some(value)
            }
            _ => {}
        }
    }
    Ok(hooks)
}

fn decode_flutter_bitmap<'a>(
    descriptor: &[u8],
    read: impl Fn(u64) -> Option<&'a [u8]>,
    target_width: u32,
    target_height: u32,
) -> Option<Bitmap> {
    // ImageDescriptor contains the SkData reference before the image
    // generator and SkImageInfo. Raw descriptors carry an optional stride.
    let data = read(u64_at(descriptor, 0x28).ok()?)?;
    let size = usize::try_from(u64_at(data, 0x20).ok()?).ok()?;
    if size > MAX_BITMAP_BYTES {
        return None;
    }
    let input = read(u64_at(data, 0x18).ok()?)?.get(..size)?;
    let bitmap = if u64_at(descriptor, 0x30).ok()? != 0 {
        Bitmap::decode(input)?
    } else {
        let width = u32_at(descriptor, 0x50).ok()?;
        let height = u32_at(descriptor, 0x54).ok()?;
        let bgra = match u32_at(descriptor, 0x48).ok()? {
            4 => false,
            6 => true,
            _ => return None,
        };
        let stride = if *descriptor.get(0x60)? != 0 {
            usize::try_from(u64_at(descriptor, 0x58).ok()?).ok()?
        } else {
            (width as usize).checked_mul(4)?
        };
        Bitmap::from_raw(width, height, stride, input, bgra)?
    };
    let width = if target_width > 0 { target_width } else { bitmap.width };
    let height = if target_height > 0 { target_height } else { bitmap.height };
    bitmap.resize(width, height)
}

fn read_flutter_gradient(bytes: &[u8], vtables: &[Option<u64>; 3]) -> Option<Gradient> {
    // Flutter 3.32 ARM64 stores a vptr, a column-major matrix, tile mode,
    // stop count and gradient geometry, followed by the colors and stops.
    const HEADER: usize = 0x60;
    const COLOR_SIZE: usize = 20;
    let vptr = u64_at(bytes, 0).ok()?;
    let kind = vtables.iter().position(|&address| address == Some(vptr))?;
    let scalar = |offset| {
        let value = f32::from_bits(u32_at(bytes, offset).ok()?);
        value.is_finite().then_some(value)
    };
    let mut matrix = [0.0; 16];
    for (index, entry) in matrix.iter_mut().enumerate() {
        *entry = scalar(8 + 4 * index)?;
    }
    if matrix[3] != 0.0 || matrix[7] != 0.0 || matrix[15] != 1.0 {
        return None;
    }
    let transform = Affine2D {
        a: matrix[0],
        b: matrix[1],
        c: matrix[4],
        d: matrix[5],
        tx: matrix[12],
        ty: matrix[13],
    };
    let tile_mode = match u32_at(bytes, 0x48).ok()? {
        0 => TileMode::Clamp,
        1 => TileMode::Repeat,
        2 => TileMode::Mirror,
        3 => TileMode::Decal,
        _ => return None,
    };
    let count = u32_at(bytes, 0x4c).ok()? as usize;
    if !(1..=4096).contains(&count) || bytes.len() < HEADER + count * (COLOR_SIZE + 4) {
        return None;
    }
    let origin = (scalar(0x50)?, scalar(0x54)?);
    let third = scalar(0x58)?;
    let geometry = match kind {
        0 => GradientGeometry::Linear {
            start: origin,
            end: (third, scalar(0x5c)?),
        },
        1 => GradientGeometry::Radial {
            center: origin,
            radius: third,
        },
        _ => GradientGeometry::Sweep {
            center: origin,
            start: third,
            end: scalar(0x5c)?,
        },
    };
    let mut stops = Vec::with_capacity(count);
    for i in 0..count {
        let color = HEADER + i * COLOR_SIZE;
        let stop = scalar(HEADER + count * COLOR_SIZE + i * 4)?;
        if stops.last().is_some_and(|(previous, _)| *previous > stop) {
            return None;
        }
        let rgba = RgbaColor::from_dl_argb_f32(
            scalar(color)?,
            scalar(color + 4)?,
            scalar(color + 8)?,
            scalar(color + 12)?,
        );
        stops.push((stop, rgba));
    }
    Some(Gradient {
        geometry,
        transform,
        tile_mode,
        stops,
    })
}

fn load_imports<'a>(
    image: &'a [u8],
    segment_command: &[u8],
    symbols: Option<&[u8]>,
    dynamic_symbols: Option<&[u8]>,
    base: u64,
    size: usize,
    executable: bool,
) -> Result<BTreeMap<u64, &'a str>, String> {
    let mut imports = BTreeMap::new();
    let sections = table(segment_command, 72, u32_at(segment_command, 64)?, 80)?;
    for section in sections.as_chunks::<80>().0 {
        let width = match u32_at(section, 64)? & 0xff {
            S_SYMBOL_STUBS if executable => u32_at(section, 72)? as usize,
            S_NON_LAZY_SYMBOL_POINTERS | S_LAZY_SYMBOL_POINTERS if !executable => 8,
            _ => continue,
        };
        let address = u64_at(section, 32)?;
        let length = usize_at(section, 40)?;
        if width == 0
            || !width.is_multiple_of(4)
            || !length.is_multiple_of(width)
            || !address.is_multiple_of(4)
            || guest_offset(address, base, size, length).is_none()
        {
            return Err("Invalid Mach-O indirect symbol section.".into());
        }

        let symtab = symbols.ok_or("Missing Mach-O symbol table for imports.")?;
        let dysymtab =
            dynamic_symbols.ok_or("Missing Mach-O indirect symbol table for imports.")?;
        let entries = table(image, u32_at(symtab, 8)? as usize, u32_at(symtab, 12)?, 16)?;
        let strings = range(
            image,
            u32_at(symtab, 16)? as usize,
            u32_at(symtab, 20)? as usize,
        )?;
        let indirect = table(
            image,
            u32_at(dysymtab, 56)? as usize,
            u32_at(dysymtab, 60)?,
            4,
        )?;
        let start = (u32_at(section, 68)? as usize)
            .checked_mul(4)
            .ok_or("Mach-O indirect symbol offset overflow.")?;
        let stubs = range(indirect, start, length / width * 4)?;

        for (slot, symbol_index) in stubs.as_chunks::<4>().0.iter().enumerate() {
            let index = u32::from_le_bytes(*symbol_index);
            // Local and absolute indirect entries have no external symbol.
            if index & 0xc000_0000 != 0 {
                continue;
            }
            let symbol = table(
                entries,
                (index as usize)
                    .checked_mul(16)
                    .ok_or("Mach-O symbol index overflow.")?,
                1,
                16,
            )?;
            if symbol[4] & 0xef != 1 {
                continue;
            }
            let name_start = u32_at(symbol, 0)? as usize;
            let bytes = strings
                .get(name_start..)
                .ok_or("Invalid Mach-O symbol string offset.")?;
            let end = bytes
                .iter()
                .position(|byte| *byte == 0)
                .ok_or("Unterminated Mach-O symbol name.")?;
            let name =
                std::str::from_utf8(&bytes[..end]).map_err(|_| "Non-UTF-8 Mach-O symbol name.")?;
            let stub = address + (slot * width) as u64;
            if imports.insert(stub, name).is_some() {
                return Err("Overlapping Mach-O import slots.".into());
            }
        }
    }
    Ok(imports)
}

fn table(bytes: &[u8], offset: usize, count: u32, width: usize) -> Result<&[u8], String> {
    let length = (count as usize)
        .checked_mul(width)
        .ok_or("Mach-O table size overflow.")?;
    range(bytes, offset, length)
}

fn is_callable_pointer(name: &str) -> bool {
    simulator_darwin::is_math_symbol(name)
        || matches!(
            name,
            "_abs"
                | "_objc_retain"
                | "_objc_release"
                | "_objc_msgSend"
                | "__tlv_bootstrap"
                | "_free"
                | "_malloc"
                | "_calloc"
                | "_realloc"
                | "_memcpy"
                | "_memmove"
                | "_memset"
                | "_strlen"
                | "_strcmp"
                | "_memcmp"
                | "_qsort"
                | "_setjmp"
                | "__setjmp"
                | "_longjmp"
                | "__longjmp"
                | "_CFRetain"
                | "_CFRelease"
                | "_pthread_mutex_lock"
                | "_pthread_mutex_unlock"
        )
}

fn call_import(name: &str, argument: u64) -> Result<u64, String> {
    match name {
        // C abs uses only the low 32 bits of the argument and result registers.
        "_abs" => Ok(u64::from((argument as i32).wrapping_abs() as u32)),
        _ => Err(format!("Unsupported iOS import {name}.")),
    }
}

#[cfg(test)]
fn execute(image: Executable<'_>) -> Result<u64, String> {
    execute_entry(&image, [0, 0], call_import)
}

pub fn run_preview_event(image: &[u8], count: u64, tapped: bool) -> Result<u64, String> {
    let mut presented = None;
    execute_entry(
        &load_executable(image)?,
        [count, u64::from(tapped)],
        |name, value| {
            if name == "_ycode_present_counter" {
                presented = Some(value);
                Ok(0)
            } else {
                call_import(name, value)
            }
        },
    )?;
    presented.ok_or_else(|| "Guest did not present a counter.".into())
}

fn execute_entry(
    image: &Executable<'_>,
    arguments: [u64; 2],
    host_call: impl FnMut(&str, u64) -> Result<u64, String>,
) -> Result<u64, String> {
    #[cfg(test)]
    let limit = TEST_MAX_STEPS;
    #[cfg(not(test))]
    let limit = MAX_STEPS;
    execute_with_limit(image, arguments, host_call, None, limit)
}

struct MappedData {
    address: u64,
    writable: bool,
    executable: bool,
    bytes: Vec<u8>,
}

impl MappedData {
    fn new(segment: &DataSegment<'_>, address: u64) -> Self {
        let mut bytes = vec![0; segment.size];
        bytes[..segment.bytes.len()].copy_from_slice(segment.bytes);
        Self {
            address,
            writable: segment.writable,
            executable: false,
            bytes,
        }
    }
}

fn apply_library_rebases(
    locations: &[u64],
    original_base: u64,
    mapped_base: u64,
    data: &mut [MappedData],
) -> Result<(), String> {
    for &slot in locations {
        let mapped_slot = slot
            .checked_sub(original_base)
            .and_then(|offset| mapped_base.checked_add(offset))
            .ok_or("Mach-O rebase location is outside its image.")?;
        let pointer = mapped_data_slice_mut(data, mapped_slot, 8)
            .ok_or("Mach-O rebase location is outside mapped data.")?;
        let target = u64_at(pointer, 0)?;
        let relocated = target
            .checked_sub(original_base)
            .and_then(|offset| mapped_base.checked_add(offset))
            .ok_or("Mach-O rebase target address overflow.")?;
        pointer.copy_from_slice(&relocated.to_le_bytes());
    }
    Ok(())
}

fn mapped_data_slice_mut(
    data: &mut [MappedData],
    address: u64,
    width: usize,
) -> Option<&mut [u8]> {
    data.iter_mut().find_map(|segment| {
        let offset = guest_offset(address, segment.address, segment.bytes.len(), width)?;
        Some(&mut segment.bytes[offset..offset + width])
    })
}

fn coalesce_mapped_data(data: &mut Vec<MappedData>) {
    data.sort_unstable_by_key(|seg| seg.address);
    let mut merged: Vec<MappedData> = Vec::with_capacity(data.len());
    for seg in data.drain(..) {
        if let Some(last) = merged.last_mut()
            && last.address >= GUEST_MMAP_BASE
            && last.address + last.bytes.len() as u64 == seg.address
            && last.writable == seg.writable
            && last.executable == seg.executable
        {
            last.bytes.extend_from_slice(&seg.bytes);
            continue;
        }
        merged.push(seg);
    }
    *data = merged;
}

struct Library {
    path: PathBuf,
    base: u64,
    exports: Vec<u8>,
}

#[derive(Default)]
struct PageBloom([u64; 16]);

impl PageBloom {
    #[inline(always)]
    fn mark(&mut self, address: u64) {
        let bit = ((address >> 12) & 1023) as usize;
        self.0[bit >> 6] |= 1_u64 << (bit & 63);
    }

    #[inline(always)]
    fn may_contain(&self, address: u64) -> bool {
        let bit = ((address >> 12) & 1023) as usize;
        (self.0[bit >> 6] >> (bit & 63)) & 1 != 0
    }

    #[inline(always)]
    fn may_overlap(&self, lo: u64, hi: u64) -> bool {
        self.may_contain(lo) || self.may_contain(hi)
    }

    fn rebuild_imports(
        imports: &BTreeMap<u64, String>,
        pointer_imports: &BTreeMap<u64, String>,
    ) -> (Self, Self) {
        let mut call_bloom = Self::default();
        let mut ptr_bloom = Self::default();
        for &addr in imports.keys() {
            call_bloom.mark(addr);
        }
        for (&addr, name) in pointer_imports {
            ptr_bloom.mark(addr);
            if is_callable_pointer(name) {
                call_bloom.mark(addr);
            }
        }
        (call_bloom, ptr_bloom)
    }
}

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn fast_read_bytes<'a>(
    address: u64,
    width: usize,
    current_tid: usize,
    last_data: &mut usize,
    text: &'a [(u64, Cow<'_, [u8]>)],
    threads: &'a [GuestThread],
    heap: &'a GuestHeap,
    data: &'a [MappedData],
) -> Option<&'a [u8]> {
    let cur = &threads[current_tid];
    if let Some(offset) = guest_offset(address, cur.stack_base, cur.stack.len(), width) {
        return Some(&cur.stack[offset..offset + width]);
    }
    let heap_bytes = heap.bytes();
    if let Some(offset) = guest_offset(address, heap.base(), heap_bytes.len(), width) {
        return Some(&heap_bytes[offset..offset + width]);
    }
    if let Some(seg) = data.get(*last_data)
        && let Some(offset) = guest_offset(address, seg.address, seg.bytes.len(), width)
    {
        return Some(&seg.bytes[offset..offset + width]);
    }
    for (idx, seg) in data.iter().enumerate() {
        if let Some(offset) = guest_offset(address, seg.address, seg.bytes.len(), width) {
            *last_data = idx;
            return Some(&seg.bytes[offset..offset + width]);
        }
    }
    for (idx, thread) in threads.iter().enumerate() {
        if idx != current_tid
            && let Some(offset) =
                guest_offset(address, thread.stack_base, thread.stack.len(), width)
        {
            return Some(&thread.stack[offset..offset + width]);
        }
    }
    for (base, bytes) in text {
        if let Some(offset) = guest_offset(address, *base, bytes.len(), width) {
            return Some(&bytes[offset..offset + width]);
        }
    }
    None
}

#[inline(always)]
fn fast_writable_slice<'a>(
    address: u64,
    width: usize,
    current_tid: usize,
    last_data: &mut usize,
    threads: &'a mut [GuestThread],
    heap: &'a mut GuestHeap,
    data: &'a mut [MappedData],
) -> Option<&'a mut [u8]> {
    let cur = &threads[current_tid];
    if let Some(offset) = guest_offset(address, cur.stack_base, cur.stack.len(), width) {
        return Some(&mut threads[current_tid].stack[offset..offset + width]);
    }
    let heap_base = heap.base();
    let heap_bytes = heap.bytes_mut();
    if let Some(offset) = guest_offset(address, heap_base, heap_bytes.len(), width) {
        return Some(&mut heap_bytes[offset..offset + width]);
    }
    if let Some(seg) = data.get(*last_data)
        && seg.writable
        && guest_offset(address, seg.address, seg.bytes.len(), width).is_some()
    {
        let seg = &mut data[*last_data];
        let offset = (address - seg.address) as usize;
        return Some(&mut seg.bytes[offset..offset + width]);
    }
    for (idx, seg) in data.iter_mut().enumerate() {
        if !seg.writable {
            continue;
        }
        if let Some(offset) = guest_offset(address, seg.address, seg.bytes.len(), width) {
            *last_data = idx;
            return Some(&mut seg.bytes[offset..offset + width]);
        }
    }
    for (idx, thread) in threads.iter_mut().enumerate() {
        if idx != current_tid
            && let Some(offset) =
                guest_offset(address, thread.stack_base, thread.stack.len(), width)
        {
            return Some(&mut thread.stack[offset..offset + width]);
        }
    }
    None
}

fn readable_regions<'a>(
    text: &'a [(u64, Cow<'_, [u8]>)],
    threads: &'a [GuestThread],
    heap: &'a GuestHeap,
    data: &'a [MappedData],
) -> impl Iterator<Item = (u64, &'a [u8])> {
    text.iter()
        .map(|(base, bytes)| (*base, bytes.as_ref()))
        .chain(
            threads
                .iter()
                .map(|thread| (thread.stack_base, thread.stack.as_slice())),
        )
        .chain([(heap.base(), heap.bytes())])
        .chain(
            data.iter()
                .map(|segment| (segment.address, segment.bytes.as_slice())),
        )
}

/// Gives Swift runtime handlers access to guest memory and the guest heap.
struct SwiftGuest<'a, 'b> {
    text: &'a [(u64, Cow<'b, [u8]>)],
    threads: &'a mut [GuestThread],
    heap: &'a mut GuestHeap,
    data: &'a mut [MappedData],
}

impl SwiftHost for SwiftGuest<'_, '_> {
    fn read(&self, address: u64, len: usize) -> Option<Vec<u8>> {
        guest_bytes_at(
            address,
            readable_regions(self.text, self.threads, self.heap, self.data),
        )
        .and_then(|bytes| bytes.get(..len))
        .map(<[u8]>::to_vec)
    }

    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), String> {
        writable_slice(address, bytes.len(), self.threads, self.heap, self.data)
            .ok_or_else(|| format!("Swift write outside writable memory at {address:#x}."))?
            .copy_from_slice(bytes);
        Ok(())
    }

    fn alloc(&mut self, size: usize) -> Result<u64, String> {
        self.heap.alloc(size, 16, true)
    }

    fn free(&mut self, address: u64) -> Result<(), String> {
        self.heap.free(address)
    }
}

fn writable_slice<'a>(
    address: u64,
    width: usize,
    threads: &'a mut [GuestThread],
    heap: &'a mut GuestHeap,
    data: &'a mut [MappedData],
) -> Option<&'a mut [u8]> {
    for thread in threads.iter_mut() {
        if let Some(offset) = guest_offset(address, thread.stack_base, thread.stack.len(), width) {
            return Some(&mut thread.stack[offset..offset + width]);
        }
    }
    let heap_base = heap.base();
    let heap_bytes = heap.bytes_mut();
    if let Some(offset) = guest_offset(address, heap_base, heap_bytes.len(), width) {
        return Some(&mut heap_bytes[offset..offset + width]);
    }
    data.iter_mut().find_map(|segment| {
        if !segment.writable {
            return None;
        }
        let offset = guest_offset(address, segment.address, segment.bytes.len(), width)?;
        Some(&mut segment.bytes[offset..offset + width])
    })
}

struct GuestClass {
    name: Vec<u8>,
    name_address: u64,
    read_only: u64,
    metaclass_read_only: u64,
    category_instance_methods: Vec<u64>,
    category_class_methods: Vec<u64>,
    bundle_dir: Option<PathBuf>,
}

const OBJC_CLASS_DATA_OFFSET: u64 = 32;
const OBJC_CLASS_SWIFT_LEGACY: u64 = 1;
const OBJC_CLASS_SWIFT_STABLE: u64 = 2;
const SWIFT_CLASS_PRE_STABLE_ABI: u32 = 1;
/// Swift's MetadataKind::ObjCClassWrapper (0x305) wraps a plain Objective-C class.
const SWIFT_METADATA_KIND_OBJC_CLASS_WRAPPER: u64 = 0x305;

/// Swift class objects double as their own type metadata; ObjC marks them in the data bits.
fn objc_class_is_swift(class_bytes: &[u8]) -> Result<bool, String> {
    Ok(u64_at(class_bytes, OBJC_CLASS_DATA_OFFSET as usize)?
        & (OBJC_CLASS_SWIFT_LEGACY | OBJC_CLASS_SWIFT_STABLE)
        != 0)
}

#[allow(clippy::too_many_arguments)]
fn register_image_classes(
    image: &Executable<'_>,
    base: u64,
    text: &[(u64, Cow<'_, [u8]>)],
    data: &mut [MappedData],
    pointer_imports: &BTreeMap<u64, String>,
    classes: &mut BTreeMap<u64, GuestClass>,
    synthetic_categories: &mut BTreeMap<SyntheticClass, (Vec<u64>, Vec<u64>)>,
    bundle_dir: Option<&Path>,
) -> Result<(), String> {
    let relocate = |address: u64| {
        address
            .checked_sub(image.text_base)
            .and_then(|offset| base.checked_add(offset))
            .ok_or("Invalid Objective-C section address.")
    };
    let empty_heap = GuestHeap::new(GUEST_HEAP_BASE, 0);
    let read_memory =
        |address| guest_bytes_at(address, readable_regions(text, &[], &empty_heap, data));
    let read_pointer = |address| {
        read_memory(address)
            .and_then(|bytes| bytes.first_chunk::<8>())
            .map(|word| u64::from_le_bytes(*word))
            .ok_or_else(|| format!("Invalid Objective-C pointer at guest address {address:#x}."))
    };
    let mut swift_class_fixups = Vec::new();
    for segment in &image.data {
        let sections = table(segment.command, 72, u32_at(segment.command, 64)?, 80)?;
        for section in sections.as_chunks::<80>().0 {
            let name = &section[..16];
            if name != b"__objc_classlist" {
                continue;
            }
            let start = u64_at(section, 32)?;
            let size = usize_at(section, 40)?;
            if !size.is_multiple_of(8)
                || guest_offset(start, segment.address, segment.size, size).is_none()
                || size / 8 > 65_536
            {
                return Err("Invalid Objective-C class list size or location.".into());
            }
            let start = relocate(start)?;
            for offset in (0..size).step_by(8) {
                let class = read_pointer(start + offset as u64)?;
                let metaclass = read_pointer(class)?;
                let metaclass_read_only = if metaclass != 0 {
                    read_pointer(
                        metaclass
                            .checked_add(OBJC_CLASS_DATA_OFFSET)
                            .ok_or("Objective-C metaclass address overflow.")?,
                    )
                    .map(|ptr| ptr & !7)
                    .unwrap_or(0)
                } else {
                    0
                };
                // class_data_bits_t uses its low three bits for ABI flags.
                let class_data = class
                    .checked_add(OBJC_CLASS_DATA_OFFSET)
                    .ok_or("Objective-C class address overflow.")?;
                let bits = read_pointer(class_data)?;
                let read_only = bits & !7;
                // Swift binaries targeting older iOS versions set the legacy bit
                // even for stable classes. ObjC promotes those classes when loading them.
                if bits & OBJC_CLASS_SWIFT_LEGACY != 0 {
                    let class_flags = class_data
                        .checked_add(8)
                        .and_then(read_memory)
                        .and_then(|bytes| u32_at(bytes, 0).ok())
                        .ok_or("Missing guest Swift class flags.")?;
                    if class_flags & SWIFT_CLASS_PRE_STABLE_ABI == 0 {
                        swift_class_fixups.push((
                            class_data,
                            (bits & !OBJC_CLASS_SWIFT_LEGACY) | OBJC_CLASS_SWIFT_STABLE,
                        ));
                    }
                }
                let name_address = read_pointer(
                    read_only
                        .checked_add(24)
                        .ok_or("Objective-C class data overflow.")?,
                )?;
                let name = read_guest_string(
                    name_address,
                    readable_regions(text, &[], &empty_heap, data),
                )?
                .to_vec();
                if name.is_empty() {
                    return Err("Objective-C class name is empty.".into());
                }
                classes.insert(
                    class,
                    GuestClass {
                        name,
                        name_address,
                        read_only,
                        metaclass_read_only,
                        category_instance_methods: Vec::new(),
                        category_class_methods: Vec::new(),
                        bundle_dir: bundle_dir.map(Path::to_path_buf),
                    },
                );
            }
        }
    }
    for segment in &image.data {
        let sections = table(segment.command, 72, u32_at(segment.command, 64)?, 80)?;
        for section in sections.as_chunks::<80>().0 {
            let name = &section[..16];
            if !name.starts_with(b"__objc_catlist\0") && name != b"__objc_catlist2\0" {
                continue;
            }
            let start = u64_at(section, 32)?;
            let size = usize_at(section, 40)?;
            if !size.is_multiple_of(8)
                || guest_offset(start, segment.address, segment.size, size).is_none()
                || size / 8 > 65_536
            {
                return Err("Invalid Objective-C category list size or location.".into());
            }
            let start = relocate(start)?;
            for offset in (0..size).step_by(8) {
                let category = read_pointer(start + offset as u64)?;
                if category == 0 {
                    continue;
                }
                let cls_slot = category
                    .checked_add(8)
                    .ok_or("Objective-C category address overflow.")?;
                let inst_methods = read_pointer(
                    category
                        .checked_add(16)
                        .ok_or("Objective-C category address overflow.")?,
                )?;
                let class_methods = read_pointer(
                    category
                        .checked_add(24)
                        .ok_or("Objective-C category address overflow.")?,
                )?;
                if let Some(symbol) = pointer_imports.get(&cls_slot) {
                    if let Some(synth) = SyntheticClass::from_symbol(symbol) {
                        let entry = synthetic_categories.entry(synth).or_default();
                        if inst_methods != 0 {
                            entry.0.push(inst_methods);
                        }
                        if class_methods != 0 {
                            entry.1.push(class_methods);
                        }
                    }
                } else {
                    let cls = read_pointer(cls_slot)?;
                    if let Some(record) = classes.get_mut(&cls) {
                        if inst_methods != 0 {
                            record.category_instance_methods.push(inst_methods);
                        }
                        if class_methods != 0 {
                            record.category_class_methods.push(class_methods);
                        }
                    }
                }
            }
        }
    }
    for (slot, bits) in swift_class_fixups {
        // This is an image load fixup, so it can update a guest read-only segment.
        mapped_data_slice_mut(data, slot, 8)
            .ok_or("Swift class fixup location is outside mapped data.")?
            .copy_from_slice(&bits.to_le_bytes());
    }
    Ok(())
}

fn guest_class_method<'a>(
    class: &GuestClass,
    selector: &[u8],
    memory: impl Fn(u64) -> Option<&'a [u8]>,
) -> Result<Option<(u64, u64)>, String> {
    for &list in class.category_instance_methods.iter().rev() {
        if let Some(found) = find_method_in_list(list, selector, &memory)? {
            return Ok(Some(found));
        }
    }
    guest_method_in_ro(class.read_only, selector, memory)
}

fn inherited_guest_method<'a>(
    mut class: u64,
    selector: &[u8],
    classes: &BTreeMap<u64, GuestClass>,
    memory: impl Fn(u64) -> Option<&'a [u8]>,
    parent: impl Fn(u64) -> Result<Option<u64>, String>,
) -> Result<Option<(u64, u64)>, String> {
    for _ in 0..256 {
        let Some(record) = classes.get(&class) else {
            break;
        };
        if let Some(method) = guest_class_method(record, selector, &memory)? {
            return Ok(Some(method));
        }
        let Some(superclass) = parent(class)? else {
            break;
        };
        class = superclass;
    }
    Ok(None)
}

fn guest_superclass<'a>(
    class: u64,
    memory: impl Fn(u64) -> Option<&'a [u8]>,
    pointer_imports: &BTreeMap<u64, String>,
    bindings: &BTreeMap<u64, PathBuf>,
    libraries: &[Library],
) -> Result<Option<u64>, String> {
    let slot = class
        .checked_add(8)
        .ok_or("Objective-C superclass address overflow.")?;
    if let Some(symbol) = pointer_imports.get(&slot) {
        return bound_export(slot, symbol, bindings, libraries);
    }
    let bytes = memory(slot).ok_or("Unmapped Objective-C superclass field.")?;
    let value = u64_at(bytes, 0)?;
    Ok((value != 0).then_some(value))
}

fn guest_method_in_ro<'a>(
    read_only: u64,
    selector: &[u8],
    memory: impl Fn(u64) -> Option<&'a [u8]>,
) -> Result<Option<(u64, u64)>, String> {
    let record = memory(read_only).ok_or("Unmapped Objective-C class record.")?;
    let methods = u64_at(record, 32)?;
    if methods == 0 {
        return Ok(None);
    }
    find_method_in_list(methods, selector, &memory)
}

fn find_method_in_list<'a>(
    methods: u64,
    selector: &[u8],
    memory: &impl Fn(u64) -> Option<&'a [u8]>,
) -> Result<Option<(u64, u64)>, String> {
    let list = memory(methods).ok_or("Unmapped Objective-C method list.")?;
    let flags = u32_at(list, 0)?;
    let relative = flags & 0x8000_0000 != 0;
    let direct = flags & 0x4000_0000 != 0;
    let stride = (flags & 0x0000_fffc) as usize;
    let count = u32_at(list, 4)?;
    if stride < if relative { 12 } else { 24 } || count > 65_536 {
        return Err("Invalid Objective-C method list layout.".into());
    }
    for (index, entry) in table(list, 8, count, stride)?.chunks(stride).enumerate() {
        let address = methods
            .checked_add(8 + (index * stride) as u64)
            .ok_or("Objective-C method address overflow.")?;
        let relative_field = |offset: usize| -> Result<u64, String> {
            address
                .checked_add(offset as u64)
                .and_then(|field| {
                    field.checked_add_signed(i64::from(u32_at(entry, offset).ok()? as i32))
                })
                .ok_or_else(|| "Invalid relative Objective-C method field.".into())
        };
        let (name, code) = if relative {
            let reference = relative_field(0)?;
            let name = if direct {
                reference
            } else {
                u64_at(
                    memory(reference).ok_or("Unmapped Objective-C selector reference.")?,
                    0,
                )?
            };
            (name, relative_field(8)?)
        } else {
            (u64_at(entry, 0)?, u64_at(entry, 16)?)
        };
        let bytes = memory(name).ok_or("Unmapped Objective-C selector string.")?;
        if bytes.get(..selector.len()) == Some(selector) && bytes.get(selector.len()) == Some(&0) {
            return Ok(Some((name, code)));
        }
    }
    Ok(None)
}

fn bound_export(
    slot: u64,
    symbol: &str,
    bindings: &BTreeMap<u64, PathBuf>,
    libraries: &[Library],
) -> Result<Option<u64>, String> {
    let Some(library) = bindings
        .get(&slot)
        .and_then(|path| libraries.iter().find(|library| &library.path == path))
    else {
        return Ok(None);
    };
    Ok(
        simulator_exports::lookup(&library.exports, symbol.as_bytes())?
            .and_then(|offset| library.base.checked_add(offset)),
    )
}

#[derive(Default)]
struct GuestObjects {
    allocated: usize,
    live: BTreeMap<u64, (u64, usize)>,
}

impl GuestObjects {
    fn allocate<'a>(
        &mut self,
        class: u64,
        classes: &BTreeMap<u64, GuestClass>,
        memory: impl Fn(u64) -> Option<&'a [u8]>,
        parent: impl Fn(u64) -> Result<Option<u64>, String>,
    ) -> Result<MappedData, String> {
        let mut size = 8;
        let mut current = class;
        let mut visited = BTreeSet::new();
        while let Some(record) = classes.get(&current) {
            if !visited.insert(current) || visited.len() > 256 {
                return Err("Invalid Objective-C superclass chain.".into());
            }
            let bytes = memory(record.read_only).ok_or("Unmapped Objective-C class record.")?;
            size = size.max(u32_at(bytes, 8)? as usize);
            let Some(next) = parent(current)? else {
                break;
            };
            current = next;
        }
        if visited.is_empty() {
            return Err(format!(
                "Cannot allocate unregistered Objective-C class {class:#x}."
            ));
        }
        let offset = self.allocated.next_multiple_of(16);
        self.allocated = offset
            .checked_add(size)
            .filter(|size| *size <= MAX_GUEST_OBJECT_BYTES)
            .ok_or("Guest Objective-C object allocation budget exceeded.")?;
        let address = GUEST_OBJECT_BASE + offset as u64;
        let mut bytes = vec![0; size];
        bytes[..8].copy_from_slice(&class.to_le_bytes());
        self.live.insert(address, (class, 1));
        Ok(MappedData {
            address,
            writable: true,
            executable: false,
            bytes,
        })
    }
}

fn collect_mod_init_funcs(
    image: &Executable<'_>,
    base: u64,
    text: &[(u64, Cow<'_, [u8]>)],
    data: &[MappedData],
) -> Result<Vec<u64>, String> {
    let relocate = |address: u64| {
        address
            .checked_sub(image.text_base)
            .and_then(|offset| base.checked_add(offset))
            .ok_or("Invalid __mod_init_func section address.")
    };
    let empty_heap = GuestHeap::new(GUEST_HEAP_BASE, 0);
    let mut funcs = Vec::new();
    for segment in &image.data {
        let sections = table(segment.command, 72, u32_at(segment.command, 64)?, 80)?;
        for section in sections.as_chunks::<80>().0 {
            if u32_at(section, 64)? & 0xff != S_MOD_INIT_FUNC_POINTERS {
                continue;
            }
            let start = u64_at(section, 32)?;
            let size = usize_at(section, 40)?;
            if !size.is_multiple_of(8)
                || guest_offset(start, segment.address, segment.size, size).is_none()
                || size / 8 > 65_536
            {
                return Err("Invalid __mod_init_func section layout.".into());
            }
            let start = relocate(start)?;
            for offset in (0..size).step_by(8) {
                let bytes = guest_bytes_at(
                    start + offset as u64,
                    readable_regions(text, &[], &empty_heap, data),
                )
                .and_then(|b| b.first_chunk::<8>())
                .ok_or("Unmapped __mod_init_func pointer.")?;
                let addr = u64::from_le_bytes(*bytes);
                if addr != 0 {
                    funcs.push(addr);
                }
            }
        }
    }
    Ok(funcs)
}

#[allow(clippy::too_many_arguments)]
fn load_library_tree(
    initial: Vec<PathBuf>,
    executable: &Path,
    main_rpaths: &[&str],
    text: &mut Vec<(u64, Cow<'_, [u8]>)>,
    data: &mut Vec<MappedData>,
    libraries: &mut Vec<Library>,
    imports: &mut BTreeMap<u64, String>,
    pointer_imports: &mut BTreeMap<u64, String>,
    classes: &mut BTreeMap<u64, GuestClass>,
    synthetic_categories: &mut BTreeMap<SyntheticClass, (Vec<u64>, Vec<u64>)>,
    binding_libraries: &mut BTreeMap<u64, PathBuf>,
    flutter_hooks: &mut FlutterHooks,
) -> Result<Vec<u64>, String> {
    let mut pending = initial;
    let mut init_funcs = Vec::new();
    while let Some(path) = pending.pop() {
        if libraries.iter().any(|lib| lib.path == path) {
            continue;
        }
        let stride = 256 * 1024 * 1024;
        if libraries.len() >= 32 {
            return Err("Guest library count exceeds the simulator budget.".into());
        }
        let base = 0x1000_0000_0000 + libraries.len() as u64 * stride;
        let overlaps = |address: u64, size: usize| {
            address < base + stride && address.saturating_add(size as u64) > base
        };
        if text
            .iter()
            .any(|(address, bytes)| overlaps(*address, bytes.len()))
            || data
                .iter()
                .any(|segment| overlaps(segment.address, segment.bytes.len()))
        {
            return Err("Guest library mapping overlaps an existing image.".into());
        }
        let metadata = fs::metadata(&path).map_err(|error| error.to_string())?;
        if metadata.len() > MAX_DATA_BYTES as u64 {
            return Err(format!(
                "Guest library exceeds the size budget: {}.",
                path.display()
            ));
        }
        let file =
            fs::read(&path).map_err(|error| format!("Could not read guest library: {error}"))?;
        let library = load_image(&file, MH_DYLIB)?;
        let relocate = |address: u64, size: usize| -> Result<u64, String> {
            let offset = address
                .checked_sub(library.text_base)
                .ok_or("Guest library segment precedes its image base.")?;
            if offset
                .checked_add(size as u64)
                .is_none_or(|end| end > stride)
            {
                return Err("Guest library exceeds its virtual address allocation.".into());
            }
            Ok(base + offset)
        };
        let mapped_bytes: usize = data
            .iter()
            .map(|segment| segment.bytes.len())
            .sum::<usize>()
            + text.iter().map(|(_, bytes)| bytes.len()).sum::<usize>()
            + libraries.iter().map(|lib| lib.exports.len()).sum::<usize>();
        let new_bytes: usize = library
            .data
            .iter()
            .map(|segment| segment.size)
            .sum::<usize>()
            + library.text.len()
            + library.exports.len();
        if mapped_bytes
            .checked_add(new_bytes)
            .is_none_or(|total| total > MAX_DATA_BYTES)
        {
            return Err("Guest library mappings exceed the simulator memory budget.".into());
        }
        let mut mapped = library
            .data
            .iter()
            .map(|segment| {
                Ok(MappedData::new(
                    segment,
                    relocate(segment.address, segment.size)?,
                ))
            })
            .collect::<Result<Vec<_>, String>>()?;
        apply_library_rebases(&library.rebases, library.text_base, base, &mut mapped)?;
        text.push((
            relocate(library.text_base, library.text.len())?,
            Cow::Owned(library.text.to_vec()),
        ));
        data.extend(mapped);
        for (&address, &name) in &library.imports {
            imports.insert(relocate(address, 4)?, name.to_owned());
        }
        for (&address, &name) in &library.pointer_imports {
            pointer_imports.insert(relocate(address, 8)?, name.to_owned());
        }
        if let Some(addr) = library.flutter_hooks.surface_frame_submit {
            flutter_hooks.surface_frame_submit = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.surface_frame_build_dl {
            flutter_hooks.surface_frame_build_dl = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.display_list_dispatch {
            flutter_hooks.display_list_dispatch = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.dl_path_dispatch {
            flutter_hooks.dl_path_dispatch = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.trace_notify_created {
            flutter_hooks.trace_notify_created = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.trace_ios_surface_create {
            flutter_hooks.trace_ios_surface_create = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.trace_noop_gpu_surface {
            flutter_hooks.trace_noop_gpu_surface = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.trace_animator_begin_frame {
            flutter_hooks.trace_animator_begin_frame = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.trace_animator_render {
            flutter_hooks.trace_animator_render = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.trace_rasterizer_draw {
            flutter_hooks.trace_rasterizer_draw = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.image_decode {
            flutter_hooks.image_decode = Some(relocate(addr, 4)?);
        }
        if let Some(addr) = library.flutter_hooks.single_frame_callback {
            flutter_hooks.single_frame_callback = Some(relocate(addr, 4)?);
        }
        for (target, source) in flutter_hooks
            .gradient_vtables
            .iter_mut()
            .zip(library.flutter_hooks.gradient_vtables)
        {
            if let Some(address) = source {
                *target = Some(relocate(address, 8)?);
            }
        }
        register_image_classes(
            &library,
            base,
            text,
            data,
            pointer_imports,
            classes,
            synthetic_categories,
            path.parent(),
        )?;
        init_funcs.extend(collect_mod_init_funcs(&library, base, text, data)?);
        let mut search_paths = library.rpaths.clone();
        search_paths.extend_from_slice(main_rpaths);
        let dependency_paths: Vec<_> = library
            .dependencies
            .iter()
            .map(|name| resolve_guest_library(executable, &search_paths, name).ok())
            .collect();
        for (address, dependency) in &library.binding_ordinals {
            if let Some(path) = &dependency_paths[*dependency] {
                binding_libraries.insert(relocate(*address, 8)?, path.clone());
            }
        }
        pending.extend(dependency_paths.into_iter().rev().flatten());
        libraries.push(Library {
            path,
            base,
            exports: library.exports.to_vec(),
        });
    }
    Ok(init_funcs)
}

fn intern_nsstring(
    value: &[u8],
    object_strings: &mut BTreeMap<u64, Vec<u8>>,
    data: &mut Vec<MappedData>,
) -> Result<u64, String> {
    if let Some((&address, _)) = object_strings
        .iter()
        .find(|(address, existing)| {
            existing.as_slice() == value
                && !data.iter().any(|segment| segment.address == **address && segment.writable)
        })
    {
        return Ok(address);
    }
    allocate_nsstring(value, false, object_strings, data)
}

fn allocate_nsstring(
    value: &[u8],
    mutable: bool,
    object_strings: &mut BTreeMap<u64, Vec<u8>>,
    data: &mut Vec<MappedData>,
) -> Result<u64, String> {
    if object_strings.len() >= MAX_GUEST_STRINGS {
        return Err("Guest Objective-C string limit exceeded.".into());
    }
    let total_len = simulator_strings::UTF8_BIAS as usize + value.len() + 1;
    if total_len as u64 > STRING_SLOT_BYTES {
        return Err("Guest Objective-C string exceeds slot size.".into());
    }
    let address = STRING_BASE + object_strings.len() as u64 * STRING_SLOT_BYTES;
    let mut bytes = vec![0; simulator_strings::UTF8_BIAS as usize];
    bytes.extend_from_slice(value);
    bytes.push(0);
    object_strings.insert(address, value.to_vec());
    data.push(MappedData {
        address,
        writable: mutable,
        executable: false,
        bytes,
    });
    Ok(address)
}

fn replace_nsstring(
    receiver: u64,
    value: Vec<u8>,
    object_strings: &mut BTreeMap<u64, Vec<u8>>,
    data: &mut [MappedData],
) -> Result<(), String> {
    if value.len() + simulator_strings::UTF8_BIAS as usize + 1 > STRING_SLOT_BYTES as usize {
        return Err("Guest mutable string exceeds slot size.".into());
    }
    let segment = data.iter_mut().find(|entry| entry.address == receiver && entry.writable)
        .ok_or("Cannot edit an immutable guest string.")?;
    segment.bytes.truncate(simulator_strings::UTF8_BIAS as usize);
    segment.bytes.extend_from_slice(&value);
    segment.bytes.push(0);
    object_strings.insert(receiver, value);
    Ok(())
}

fn is_cfstring(address: u64, pointer_imports: &BTreeMap<u64, String>) -> bool {
    pointer_imports
        .get(&address)
        .is_some_and(|symbol| symbol == "___CFConstantStringClassReference")
}

fn format_c_printf<'a>(
    fmt: &[u8],
    args_base: u64,
    memory: impl Fn(u64) -> Option<&'a [u8]>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut arg_index = 0_u64;
    let read_arg = |idx: u64| -> u64 {
        memory(args_base + idx * 8)
            .and_then(|b| u64_at(b, 0).ok())
            .unwrap_or(0)
    };
    while i < fmt.len() {
        if fmt[i] != b'%' {
            out.push(fmt[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i < fmt.len() && fmt[i] == b'%' {
            out.push(b'%');
            i += 1;
            continue;
        }
        let mut zero_pad = false;
        let mut left_align = false;
        while i < fmt.len() && matches!(fmt[i], b'-' | b'+' | b' ' | b'#' | b'0') {
            if fmt[i] == b'0' {
                zero_pad = true;
            } else if fmt[i] == b'-' {
                left_align = true;
            }
            i += 1;
        }
        let mut width = 0_usize;
        if i < fmt.len() && fmt[i] == b'*' {
            width = (read_arg(arg_index) as i32).max(0) as usize;
            arg_index += 1;
            i += 1;
        } else {
            while i < fmt.len() && fmt[i].is_ascii_digit() {
                width = width.saturating_mul(10) + usize::from(fmt[i] - b'0');
                i += 1;
            }
        }
        let mut precision: Option<usize> = None;
        if i < fmt.len() && fmt[i] == b'.' {
            i += 1;
            if i < fmt.len() && fmt[i] == b'*' {
                precision = Some((read_arg(arg_index) as i32).max(0) as usize);
                arg_index += 1;
                i += 1;
            } else {
                let mut p = 0_usize;
                while i < fmt.len() && fmt[i].is_ascii_digit() {
                    p = p.saturating_mul(10) + usize::from(fmt[i] - b'0');
                    i += 1;
                }
                precision = Some(p);
            }
        }
        let mut long_count = 0;
        while i < fmt.len() && matches!(fmt[i], b'l' | b'h' | b'z' | b't' | b'j') {
            if matches!(fmt[i], b'l' | b'z' | b't' | b'j') {
                long_count += 1;
            }
            i += 1;
        }
        let spec = fmt.get(i).copied().unwrap_or(0);
        i += 1;
        let raw = read_arg(arg_index);
        arg_index += 1;
        let formatted: String = match spec {
            b's' => {
                if raw == 0 {
                    "(null)".to_owned()
                } else if let Some(slice) = memory(raw) {
                    let end = slice
                        .iter()
                        .take(4096)
                        .position(|&b| b == 0)
                        .unwrap_or(slice.len().min(4096));
                    let lim = precision.map_or(end, |p| end.min(p));
                    String::from_utf8_lossy(&slice[..lim]).into_owned()
                } else {
                    String::new()
                }
            }
            b'c' => ((raw as u8) as char).to_string(),
            b'd' | b'i' => {
                if long_count > 0 {
                    (raw as i64).to_string()
                } else {
                    (raw as i32).to_string()
                }
            }
            b'u' => {
                if long_count > 0 {
                    raw.to_string()
                } else {
                    (raw as u32).to_string()
                }
            }
            b'x' => {
                if long_count > 0 {
                    format!("{raw:x}")
                } else {
                    format!("{:x}", raw as u32)
                }
            }
            b'X' => {
                if long_count > 0 {
                    format!("{raw:X}")
                } else {
                    format!("{:X}", raw as u32)
                }
            }
            b'p' => format!("{raw:#x}"),
            b'f' | b'g' | b'e' => {
                let val = f64::from_bits(raw);
                if let Some(p) = precision {
                    format!("{val:.p$}")
                } else {
                    format!("{val}")
                }
            }
            _ => String::new(),
        };
        if left_align {
            out.extend_from_slice(formatted.as_bytes());
            if width > formatted.len() {
                out.extend(std::iter::repeat_n(b' ', width - formatted.len()));
            }
        } else {
            if width > formatted.len() {
                let pad = if zero_pad { b'0' } else { b' ' };
                out.extend(std::iter::repeat_n(pad, width - formatted.len()));
            }
            out.extend_from_slice(formatted.as_bytes());
        }
    }
    out
}

#[track_caller]
fn read_nsstring<'a>(
    address: u64,
    object_strings: &BTreeMap<u64, Vec<u8>>,
    pointer_imports: &BTreeMap<u64, String>,
    memory: impl Fn(u64) -> Option<&'a [u8]>,
) -> Result<Vec<u8>, String> {
    if let Some(bytes) = object_strings.get(&address) {
        return Ok(bytes.clone());
    }
    if is_cfstring(address, pointer_imports) {
        let cf = memory(address).ok_or("Unmapped CFString literal.")?;
        let data_ptr = u64_at(cf, 16)?;
        let len = usize_at(cf, 24)?;
        let bytes = memory(data_ptr)
            .and_then(|slice| slice.get(..len))
            .ok_or("Unmapped CFString backing bytes.")?;
        return Ok(bytes.to_vec());
    }
    let caller = std::panic::Location::caller();
    Err(format!(
        "Unknown NSString object at {address:#x} ({}:{}).",
        caller.file(),
        caller.line()
    ))
}

fn dict_key_bytes<'a>(
    address: u64,
    object_strings: &BTreeMap<u64, Vec<u8>>,
    pointer_imports: &BTreeMap<u64, String>,
    foundation: &FoundationState,
    memory: impl Fn(u64) -> Option<&'a [u8]>,
) -> Vec<u8> {
    if let Ok(bytes) = read_nsstring(address, object_strings, pointer_imports, memory) {
        return bytes;
    }
    match foundation.objects.get(&address).map(|o| &o.kind) {
        Some(SyntheticObjectKind::NumberInt(n)) => format!("\0int:{n}").into_bytes(),
        Some(SyntheticObjectKind::NumberBool(b)) => format!("\0bool:{b}").into_bytes(),
        Some(SyntheticObjectKind::NumberFloat(f)) => format!("\0flt:{f}").into_bytes(),
        Some(SyntheticObjectKind::Url { path }) => path.clone(),
        Some(SyntheticObjectKind::Locale { identifier }) => identifier.clone(),
        _ => address.to_le_bytes().to_vec(),
    }
}

struct CfArrayCallback {
    remaining: std::collections::VecDeque<u64>,
    callback: u64,
    context: u64,
    return_pc: u64,
}

#[derive(Default)]
struct GuestViewProperties {
    frame: [u64; 4],
    bounds: [u64; 4],
    layer: Option<u64>,
    autoresizing_mask: u64,
    multiple_touch: bool,
    accessibility_container: u64,
}

impl GuestViewProperties {
    fn set_frame(&mut self, frame: [u64; 4]) {
        self.frame = frame;
        self.bounds[2..].copy_from_slice(&frame[2..]);
    }
}

#[derive(Default)]
struct ViewHierarchy {
    children: BTreeMap<u64, Vec<u64>>,
    parents: BTreeMap<u64, u64>,
}

impl ViewHierarchy {
    // A parent owns its subviews. Reparenting transfers that ownership.
    fn add(&mut self, parent: u64, child: u64) -> Result<bool, String> {
        let mut ancestor = Some(parent);
        while let Some(view) = ancestor {
            if view == child {
                return Err("UIView cannot add itself or an ancestor as a subview.".into());
            }
            ancestor = self.parents.get(&view).copied();
        }
        let attached = self.detach(child);
        self.children.entry(parent).or_default().push(child);
        self.parents.insert(child, parent);
        Ok(!attached)
    }

    fn detach(&mut self, child: u64) -> bool {
        let Some(parent) = self.parents.remove(&child) else {
            return false;
        };
        if let Some(children) = self.children.get_mut(&parent) {
            children.retain(|&view| view != child);
        }
        true
    }

    fn remove_children(&mut self, parent: u64) -> Vec<u64> {
        let children = self.children.remove(&parent).unwrap_or_default();
        for child in &children {
            self.parents.remove(child);
        }
        children
    }
}

fn retain_subview(
    parent: u64,
    child: u64,
    hierarchy: &mut ViewHierarchy,
    objects: &mut GuestObjects,
    foundation: &mut FoundationState,
) -> Result<(), String> {
    if !objects.live.contains_key(&child)
        && !foundation
            .objects
            .get(&child)
            .is_some_and(|object| matches!(object.kind, SyntheticObjectKind::View { .. }))
    {
        return Err(format!(
            "UIView addSubview: received an unknown view at {child:#x}."
        ));
    }
    if hierarchy.add(parent, child)? {
        if let Some((_, count)) = objects.live.get_mut(&child) {
            *count = count
                .checked_add(1)
                .ok_or("Guest Objective-C reference count overflow.")?;
        } else {
            foundation.retain(child);
        }
    }
    Ok(())
}

fn release_managed_reference(
    view: u64,
    hierarchy: &mut ViewHierarchy,
    guest_views: &mut BTreeMap<u64, GuestViewProperties>,
    objects: &mut GuestObjects,
    foundation: &mut FoundationState,
    heap: &mut GuestHeap,
) -> Result<(), String> {
    let mut pending = vec![view];
    while let Some(view) = pending.pop() {
        if let Some((_, count)) = objects.live.get_mut(&view) {
            if *count > 1 {
                *count -= 1;
                continue;
            }
            objects.live.remove(&view);
            if let Some(layer) = guest_views.remove(&view).and_then(|view| view.layer) {
                release_foundation_object(layer, foundation, heap)?;
            }
        } else {
            if let Some(object) = foundation.objects.get_mut(&view)
                && object.refcount == 1
                && !object.immortal
                && let SyntheticObjectKind::CfDictionary {
                    entries,
                    retains_keys,
                    retains_values,
                } = &mut object.kind
            {
                for (key, value) in std::mem::take(entries) {
                    if *retains_keys {
                        pending.push(key);
                    }
                    if *retains_values {
                        pending.push(value);
                    }
                }
            }
            release_foundation_object(view, foundation, heap)?;
            if foundation.objects.contains_key(&view) {
                continue;
            }
        }
        hierarchy.detach(view);
        pending.extend(hierarchy.remove_children(view));
    }
    Ok(())
}

const CF_CLOCK_EPOCH: f64 = 750_000_000.0;

fn duration_ns(seconds: f64) -> Option<u64> {
    let nanos = seconds.max(0.0) * 1_000_000_000.0;
    (seconds.is_finite() && nanos < u64::MAX as f64).then(|| nanos.ceil() as u64)
}

fn next_run_loop_timer(
    sync: &SyncState,
    foundation: &FoundationState,
    run_loop: u64,
) -> Option<(u64, u64)> {
    sync.run_loops
        .get(&run_loop)?
        .timers
        .iter()
        .filter_map(|&timer| match foundation.objects.get(&timer)?.kind {
            SyntheticObjectKind::RunLoopTimer {
                deadline: Some(deadline),
                valid: true,
                ..
            } => Some((deadline, timer)),
            _ => None,
        })
        .min()
}

fn next_display_link_tick(foundation: &FoundationState, run_loop: u64) -> Option<(u64, u64)> {
    foundation
        .objects
        .iter()
        .filter_map(|(&handle, object)| match object.kind {
            SyntheticObjectKind::DisplayLink {
                run_loop: Some(attached),
                paused: false,
                invalidated: false,
                preferred_fps,
                timestamp_ns,
                ..
            } if attached == run_loop => {
                let fps = if preferred_fps == 0 {
                    SCREEN_FPS
                } else {
                    preferred_fps
                };
                let interval = 1_000_000_000 / fps.max(1);
                let next_tick = if timestamp_ns == 0 {
                    0
                } else {
                    timestamp_ns.saturating_add(interval)
                };
                Some((next_tick, handle))
            }
            _ => None,
        })
        .min()
}

fn run_loop_wake_date(
    sync: &SyncState,
    foundation: &FoundationState,
    thread: &GuestThread,
    run_loop: u64,
) -> Option<u64> {
    thread
        .run_loop_deadline
        .into_iter()
        .chain(next_run_loop_timer(sync, foundation, run_loop).map(|(deadline, _)| deadline))
        .chain(next_display_link_tick(foundation, run_loop).map(|(deadline, _)| deadline))
        .min()
}

fn wake_run_loop_deadlines(
    threads: &mut [GuestThread],
    sync: &SyncState,
    foundation: &FoundationState,
    now: u64,
) {
    for thread in threads {
        if let ThreadState::BlockedOnRunLoop { run_loop, .. } = thread.state
            && run_loop_wake_date(sync, foundation, thread, run_loop)
                .is_some_and(|deadline| deadline <= now)
        {
            thread.state = ThreadState::Runnable;
        }
    }
}

fn wake_kqueue_waiters(threads: &mut [GuestThread], vfs: &GuestVfs, now: u64) {
    for thread in threads {
        if let ThreadState::BlockedOnKqueue { queue } = thread.state
            && (thread
                .kevent_deadline
                .is_some_and(|deadline| deadline <= now)
                || vfs
                    .kqueue_read_events(queue)
                    .is_ok_and(|mut events| events.next().is_some())
                || !matches!(vfs.extra_fds.get(&queue), Some(GuestFdKind::Kqueue(_))))
        {
            thread.state = ThreadState::Runnable;
        }
    }
}

fn read_rect(vectors: &[[u8; 16]; 32]) -> [u64; 4] {
    std::array::from_fn(|i| u64::from_le_bytes(vectors[i][..8].try_into().unwrap()))
}

fn return_rect(vectors: &mut [[u8; 16]; 32], rect: [u64; 4]) {
    for (vector, component) in vectors.iter_mut().zip(rect) {
        *vector = [0; 16];
        vector[..8].copy_from_slice(&component.to_le_bytes());
    }
}

enum BlockHelperResult {
    Copy {
        block: u64,
        destination: Option<u64>,
    },
    Dispose(u64),
    DispatchAsync {
        block: u64,
        deadline: u64,
    },
}

struct GuestJumpBuffer {
    sp: u64,
    nonvolatile_registers: [u64; 12],
    nonvolatile_vectors: [[u8; 8]; 8],
    continuation_depths: [usize; 4],
}

fn store_block_capture(
    destination: u64,
    value: u64,
    threads: &mut [GuestThread],
    heap: &mut GuestHeap,
    data: &mut [MappedData],
) -> Result<(), String> {
    writable_slice(destination, 8, threads, heap, data)
        .ok_or("Unwritable guest block capture.")?
        .copy_from_slice(&value.to_le_bytes());
    Ok(())
}

fn locale_component<'a>(identifier: &'a [u8], key: &[u8]) -> Option<&'a [u8]> {
    let base = identifier
        .split(|byte| *byte == b'@')
        .next()
        .unwrap_or(identifier);
    let mut components = base.split(|byte| matches!(*byte, b'-' | b'_')).peekable();
    let language = components.next().filter(|part| !part.is_empty());
    let script =
        components.next_if(|part| part.len() == 4 && part.iter().all(u8::is_ascii_alphabetic));
    let country = components.next_if(|part| {
        (part.len() == 2 && part.iter().all(u8::is_ascii_alphabetic))
            || (part.len() == 3 && part.iter().all(u8::is_ascii_digit))
    });
    match key {
        b"languageCode" | b"kCFLocaleLanguageCode" => language,
        b"scriptCode" | b"kCFLocaleScriptCode" => script,
        b"countryCode" | b"kCFLocaleCountryCode" => country,
        b"variantCode" | b"kCFLocaleVariantCode" => {
            components.next().filter(|part| !part.is_empty())
        }
        b"localeIdentifier" => Some(identifier),
        _ => None,
    }
}

fn cf_equal(
    foundation: &FoundationState,
    left: u64,
    right: u64,
    read_string: impl Fn(u64) -> Result<Vec<u8>, String>,
) -> bool {
    if left == right {
        return left != 0;
    }
    let kind = |address| foundation.objects.get(&address).map(|object| &object.kind);
    use SyntheticObjectKind::{Font, NumberBool, NumberFloat, NumberInt};
    match (kind(left), kind(right)) {
        (Some(NumberInt(x)), Some(NumberInt(y))) => x == y,
        (Some(NumberBool(x)), Some(NumberBool(y))) => x == y,
        (Some(NumberFloat(x)), Some(NumberFloat(y))) => x == y || (x.is_nan() && y.is_nan()),
        (Some(NumberInt(x)), Some(NumberFloat(y))) | (Some(NumberFloat(y)), Some(NumberInt(x))) => {
            y.fract() == 0.0 && *y >= i64::MIN as f64 && *y < i64::MAX as f64 && *x == *y as i64
        }
        (
            Some(Font {
                index: x,
                size: xs,
                variations: xv,
            }),
            Some(Font {
                index: y,
                size: ys,
                variations: yv,
            }),
        ) => x == y && xs == ys && xv == yv,
        (None, None) => {
            read_string(left).is_ok_and(|left| read_string(right).is_ok_and(|right| left == right))
        }
        _ => false,
    }
}

fn allocate_foundation_data(
    bytes: &[u8],
    foundation: &mut FoundationState,
    heap: &mut GuestHeap,
) -> Result<u64, String> {
    let length = bytes.len();
    let address = heap.alloc(length, 16, false)?;
    let result = foundation.alloc(SyntheticObjectKind::Data { address, length }, false);
    if result.is_err() {
        heap.free(address)?;
    } else {
        let offset = (address - heap.base()) as usize;
        heap.bytes_mut()[offset..offset + length].copy_from_slice(bytes);
    }
    result
}

fn release_foundation_object(
    address: u64,
    foundation: &mut FoundationState,
    heap: &mut GuestHeap,
) -> Result<(), String> {
    if let Some(object) = foundation.objects.get(&address)
        && object.refcount == 1
        && !object.immortal
        && let SyntheticObjectKind::Data { address, .. } = object.kind
    {
        heap.free(address)?;
    }
    foundation.release(address);
    Ok(())
}

fn execute_with_limit(
    image: &Executable<'_>,
    arguments: [u64; 2],
    host_call: impl FnMut(&str, u64) -> Result<u64, String>,
    executable: Option<&Path>,
    step_limit: u64,
) -> Result<u64, String> {
    execute_with_io(image, arguments, host_call, executable, step_limit, None)
}

fn execute_with_io(
    image: &Executable<'_>,
    arguments: [u64; 2],
    mut host_call: impl FnMut(&str, u64) -> Result<u64, String>,
    executable: Option<&Path>,
    step_limit: u64,
    mut interactive: Option<&mut InteractiveIo<'_>>,
) -> Result<u64, String> {
    let device_profile = interactive
        .as_ref()
        .map_or_else(DeviceProfile::default, |io| io.device_profile);
    let [screen_width, screen_height] = device_profile.logical_size();
    let display_scale = device_profile.display_scale();
    let screen_rect = [0.0, 0.0, screen_width, screen_height].map(f64::to_bits);
    let mut threads = vec![GuestThread::new(
        0,
        GUEST_MAIN_THREAD,
        STACK_TOP,
        STACK_SIZE,
        image.entry,
        HOST_RETURN,
        &arguments,
    )];
    let mut current_tid = 0_usize;
    let mut pc = threads[0].pc;
    let mut registers = threads[0].registers;
    let mut vectors = threads[0].vectors;
    let mut sp = threads[0].sp;
    let mut flags = threads[0].flags.clone();
    let mut cxx_frames: Vec<(u64, Vec<u64>, u64)> = Vec::new();
    let mut heap = GuestHeap::new(GUEST_HEAP_BASE, GUEST_HEAP_SIZE);
    let mut data: Vec<_> = image
        .data
        .iter()
        .map(|segment| MappedData::new(segment, segment.address))
        .collect();
    let argument = executable
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .filter(|name| name.len() < GUEST_ARGV_SIZE - 16)
        .unwrap_or("Runner");
    let mut argv = Vec::with_capacity(17 + argument.len());
    argv.extend_from_slice(&(GUEST_ARGV + 16).to_le_bytes());
    argv.extend_from_slice(&0_u64.to_le_bytes());
    argv.extend_from_slice(argument.as_bytes());
    argv.push(0);
    data.push(MappedData {
        address: GUEST_ARGV,
        writable: false,
        executable: false,
        bytes: argv,
    });
    data.push(MappedData {
        address: GUEST_HOME,
        writable: false,
        executable: false,
        bytes: GUEST_HOME_PATH.to_vec(),
    });
    data.push(MappedData {
        address: GUEST_DEFAULT_RUNE_LOCALE,
        writable: false,
        executable: false,
        bytes: simulator_darwin::default_rune_locale(),
    });
    let mut text = vec![(image.text_base, Cow::Borrowed(image.text))];
    let mut libraries: Vec<Library> = Vec::new();
    let mut imports: BTreeMap<u64, String> = image
        .imports
        .iter()
        .map(|(&address, &name)| (address, name.to_owned()))
        .collect();
    let mut pointer_imports: BTreeMap<u64, String> = image
        .pointer_imports
        .iter()
        .map(|(&address, &name)| (address, name.to_owned()))
        .collect();
    let mut classes = BTreeMap::new();
    let mut synthetic_categories = BTreeMap::<SyntheticClass, (Vec<u64>, Vec<u64>)>::new();
    let app_bundle_dir = executable
        .and_then(|p| fs::canonicalize(p).ok())
        .and_then(|p| p.parent().map(Path::to_path_buf));
    register_image_classes(
        image,
        image.text_base,
        &text,
        &mut data,
        &pointer_imports,
        &mut classes,
        &mut synthetic_categories,
        app_bundle_dir.as_deref(),
    )?;
    let mut array_callbacks = BTreeMap::<usize, Vec<CfArrayCallback>>::new();
    let mut fonts = None;
    let mut logs = Vec::new();
    let mut object_strings = BTreeMap::<u64, Vec<u8>>::new();
    let mut synthetic_globals = BTreeMap::<&'static str, u64>::new();
    let mut global_bytes = Vec::new();
    for &(symbol, text_bytes) in SYNTHETIC_STRING_GLOBALS {
        let string_address = intern_nsstring(text_bytes, &mut object_strings, &mut data)?;
        let cell_address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
        global_bytes.extend_from_slice(&string_address.to_le_bytes());
        synthetic_globals.insert(symbol, cell_address);
    }
    for symbol in [
        "_UIAccessibilityBoldTextStatusDidChangeNotification",
        "_UIAccessibilityDarkerSystemColorsStatusDidChangeNotification",
        "_UIAccessibilityInvertColorsStatusDidChangeNotification",
        "_UIAccessibilityOnOffSwitchLabelsDidChangeNotification",
        "_UIAccessibilityReduceMotionStatusDidChangeNotification",
        "_UIAccessibilitySpeakScreenStatusDidChangeNotification",
        "_UIAccessibilitySwitchControlStatusDidChangeNotification",
        "_UIAccessibilityVoiceOverStatusDidChangeNotification",
        "_UIContentSizeCategoryDidChangeNotification",
    ] {
        let address = intern_nsstring(&symbol.as_bytes()[1..], &mut object_strings, &mut data)?;
        let slot = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
        global_bytes.extend_from_slice(&address.to_le_bytes());
        synthetic_globals.insert(symbol, slot);
    }
    // Block ISA symbols denote distinct opaque runtime class objects.
    for symbol in [
        "__NSConcreteStackBlock",
        "__NSConcreteGlobalBlock",
        "__NSConcreteMallocBlock",
    ] {
        let address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
        global_bytes.extend_from_slice(&[0; 256]);
        synthetic_globals.insert(symbol, address);
    }
    let bg_task_address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&0_u64.to_le_bytes());
    synthetic_globals.insert("_UIBackgroundTaskInvalid", bg_task_address);
    synthetic_globals.insert("_kCFTypeSetCallBacks", bg_task_address);
    synthetic_globals.insert("_kCFTypeArrayCallBacks", bg_task_address);
    synthetic_globals.insert("_kIOMasterPortDefault", bg_task_address);
    for (symbol, size) in [
        ("_kCFTypeDictionaryKeyCallBacks", 48),
        ("_kCFTypeDictionaryValueCallBacks", 40),
    ] {
        let address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
        global_bytes.resize(global_bytes.len() + size, 0);
        synthetic_globals.insert(symbol, address);
    }
    synthetic_globals.insert("_kCFAllocatorDefault", bg_task_address);
    synthetic_globals.insert("_kCFAllocatorNull", bg_task_address);
    synthetic_globals.insert("___stdinp", bg_task_address);
    synthetic_globals.insert("___stderrp", bg_task_address);
    synthetic_globals.insert("___stdoutp", bg_task_address);
    let cg_zero_address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&[0_u8; 32]);
    synthetic_globals.insert("_CGPointZero", cg_zero_address);
    synthetic_globals.insert("_CGSizeZero", cg_zero_address);
    synthetic_globals.insert("_CGRectZero", cg_zero_address);
    synthetic_globals.insert("_UIEdgeInsetsZero", cg_zero_address);
    let ca_transform3d_id_address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    for i in 0..16 {
        let val = if i % 5 == 0 { 1.0_f64 } else { 0.0_f64 };
        global_bytes.extend_from_slice(&val.to_le_bytes());
    }
    synthetic_globals.insert("_CATransform3DIdentity", ca_transform3d_id_address);
    let cg_rect_null_address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    for val in [f64::INFINITY, f64::INFINITY, 0.0, 0.0] {
        global_bytes.extend_from_slice(&val.to_le_bytes());
    }
    synthetic_globals.insert("_CGRectNull", cg_rect_null_address);
    let cg_affine_id_address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    for val in [1.0_f64, 0.0, 0.0, 1.0, 0.0, 0.0] {
        global_bytes.extend_from_slice(&val.to_le_bytes());
    }
    synthetic_globals.insert("_CGAffineTransformIdentity", cg_affine_id_address);
    let mach_task_self_address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&1_u64.to_le_bytes());
    synthetic_globals.insert("_mach_task_self_", mach_task_self_address);
    let dispatch_main_q_address = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&[0_u8; 64]);
    synthetic_globals.insert("__dispatch_main_q", dispatch_main_q_address);
    let mut foundation = FoundationState::new(GUEST_SYNTHETIC_OBJECT_BASE);
    let empty_array_obj =
        foundation.alloc(SyntheticObjectKind::Array { items: Vec::new() }, true)?;
    let empty_array_slot = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&empty_array_obj.to_le_bytes());
    synthetic_globals.insert("___NSArray0__", empty_array_slot);
    let empty_dict_obj = foundation.alloc(
        SyntheticObjectKind::Dictionary {
            entries: plist::Dictionary::new(),
        },
        true,
    )?;
    let empty_dict_slot = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&empty_dict_obj.to_le_bytes());
    synthetic_globals.insert("___NSDictionary0__", empty_dict_slot);
    let cf_true_obj = foundation.alloc(SyntheticObjectKind::NumberBool(true), true)?;
    let cf_true_slot = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&cf_true_obj.to_le_bytes());
    synthetic_globals.insert("_kCFBooleanTrue", cf_true_slot);
    let cf_false_obj = foundation.alloc(SyntheticObjectKind::NumberBool(false), true)?;
    let cf_false_slot = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&cf_false_obj.to_le_bytes());
    synthetic_globals.insert("_kCFBooleanFalse", cf_false_slot);
    let cf_null_obj = foundation.alloc(SyntheticObjectKind::Null, true)?;
    let cf_null_slot = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&cf_null_obj.to_le_bytes());
    synthetic_globals.insert("_kCFNull", cf_null_slot);
    for (trait_sym, trait_bits) in [
        ("_UIAccessibilityTraitNone", 0_u64),
        ("_UIAccessibilityTraitButton", 1 << 0),
        ("_UIAccessibilityTraitLink", 1 << 1),
        ("_UIAccessibilityTraitImage", 1 << 2),
        ("_UIAccessibilityTraitSelected", 1 << 3),
        ("_UIAccessibilityTraitStaticText", 1 << 6),
        ("_UIAccessibilityTraitNotEnabled", 1 << 8),
        ("_UIAccessibilityTraitUpdatesFrequently", 1 << 9),
        ("_UIAccessibilityTraitAdjustable", 1 << 12),
        ("_UIAccessibilityTraitHeader", 1 << 16),
    ] {
        let slot = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
        global_bytes.extend_from_slice(&trait_bits.to_le_bytes());
        synthetic_globals.insert(trait_sym, slot);
    }
    let enum_mutation_guard_addr = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&0_u64.to_le_bytes());
    let dl_op_vtable_addr = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    for slot in 0..DL_OP_TRAP_COUNT {
        global_bytes.extend_from_slice(&(DL_OP_TRAP_BASE + slot * 8).to_le_bytes());
    }
    let dl_op_receiver_addr = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&dl_op_vtable_addr.to_le_bytes());
    let dl_path_vtable_addr = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    for slot in 0..DL_PATH_TRAP_COUNT {
        global_bytes.extend_from_slice(&(DL_PATH_TRAP_BASE + slot * 8).to_le_bytes());
    }
    let dl_path_receiver_addr = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    global_bytes.extend_from_slice(&dl_path_vtable_addr.to_le_bytes());
    let dl_image_vtable_addr = GUEST_SYNTHETIC_GLOBAL_BASE + global_bytes.len() as u64;
    for slot in 0..DL_IMAGE_TRAP_COUNT {
        global_bytes.extend_from_slice(&(DL_IMAGE_TRAP_BASE + slot * 8).to_le_bytes());
    }
    assert!(
        global_bytes.len() <= 0x1000,
        "Synthetic global table overflowed its 4 KiB page."
    );
    data.push(MappedData {
        address: GUEST_SYNTHETIC_GLOBAL_BASE,
        writable: false,
        executable: false,
        bytes: global_bytes,
    });
    let info_plist = executable
        .and_then(Path::parent)
        .map(|dir| dir.join("Info.plist"))
        .and_then(|path| plist::Value::from_file(path).ok())
        .and_then(plist::Value::into_dictionary);
    let mut binding_libraries = BTreeMap::<u64, PathBuf>::new();
    let mut flutter_hooks = image.flutter_hooks;
    let mut flutter_captures: BTreeMap<usize, FlutterFrameCapture> = BTreeMap::new();
    let mut rendered_frame_count: u64 = 0;
    let mut last_touch_frame: u64 = 0;
    let mut active_touch: Option<u64> = None;
    let mut sync = SyncState::default();
    let mut vfs = GuestVfs::new();
    let mut next_mmap_addr = GUEST_MMAP_BASE;
    let mut total_mmap_bytes: usize = 0;
    let mut thread_errno_addrs: BTreeMap<usize, u64> = BTreeMap::new();
    let mut root_view_controller: Option<u64> = None;
    let mut root_controller_view: u64 = 0;
    let mut first_responder: Option<u64> = None;
    let mut guest_pasteboard: Option<u64> = None;
    let mut root_view_lifecycle = ROOT_VIEW_LIFECYCLE.iter();
    let mut guest_views = BTreeMap::<u64, GuestViewProperties>::new();
    let mut view_hierarchy = ViewHierarchy::default();
    let mut io_iterators = BTreeSet::new();
    let mut next_io_iterator = 0x4950_0000_u32;
    let mut guest_time_ns: u64 = 1_000_000_000;
    let mut rng_state: u64 = 0x5eed_cafe_1234_5678;
    let mut last_log = String::new();
    let mut startup_inits = Vec::new();
    if let Some(executable) = executable {
        let dependency_paths: Vec<_> = image
            .dependencies
            .iter()
            .map(|name| resolve_guest_library(executable, &image.rpaths, name).ok())
            .collect();
        for (&address, &dependency) in &image.binding_ordinals {
            if let Some(path) = &dependency_paths[dependency] {
                binding_libraries.insert(address, path.clone());
            }
        }
        let initial: Vec<_> = dependency_paths.into_iter().rev().flatten().collect();
        startup_inits.extend(load_library_tree(
            initial,
            executable,
            &image.rpaths,
            &mut text,
            &mut data,
            &mut libraries,
            &mut imports,
            &mut pointer_imports,
            &mut classes,
            &mut synthetic_categories,
            &mut binding_libraries,
            &mut flutter_hooks,
        )?);
    }
    startup_inits.extend(collect_mod_init_funcs(
        image,
        image.text_base,
        &text,
        &data,
    )?);
    if !startup_inits.is_empty() {
        let mut reversed: Vec<u64> = startup_inits.into_iter().rev().collect();
        let first = reversed.pop().unwrap();
        let entry_pc = pc;
        cxx_frames.push((arguments[0], reversed, entry_pc));
        registers[0] = 1;
        registers[1] = GUEST_ARGV;
        registers[2] = 0;
        registers[3] = 0;
        registers[30] = HOST_CONTINUATION_RETURN;
        pc = first;
    }
    let trace_flutter = std::env::var_os("YCODE_TRACE_FLUTTER").is_some();
    if trace_flutter {
        eprintln!("[ycode-trace] flutter_hooks={flutter_hooks:?}");
    }
    let mut trace_budget: u32 = 80;
    let mut bitmaps = BTreeMap::<u64, Bitmap>::new();
    let mut bitmap_bytes = 0usize;
    let mut objects = GuestObjects::default();
    // Swift caches one ObjCClassWrapper metadata record per plain Objective-C class.
    let mut objc_class_wrappers = BTreeMap::<u64, u64>::new();
    let mut block_references = BTreeMap::<u64, usize>::new();
    let mut block_helpers = BTreeMap::<usize, Vec<(u64, BlockHelperResult)>>::new();
    let mut dispatch_queue = Vec::<(u64, u64)>::new();
    let mut dispatch_active = Vec::<u64>::new();
    let mut jump_buffers = BTreeMap::<(usize, u64), GuestJumpBuffer>::new();
    let mut delegate_started = false;
    let mut app_delegate = 0;
    let mut launch_callback = None;
    let mut slice_steps: u64 = 0;
    let (mut swift, swift_data) = SwiftState::install()?;
    data.push(MappedData {
        address: SWIFT_DATA_BASE,
        writable: true,
        executable: false,
        bytes: swift_data,
    });
    for (address, name) in swift.stubs() {
        imports.insert(address, name.to_owned());
    }
    let (mut import_bloom, mut pointer_import_bloom) =
        PageBloom::rebuild_imports(&imports, &pointer_imports);
    let mut last_fetch: (bool, usize) = (true, 0);
    let mut last_data_read: usize = 0;
    let mut last_data_write: usize = 0;
    macro_rules! yield_to_next_thread {
        () => {{
            threads[current_tid].pc = pc;
            threads[current_tid].sp = sp;
            threads[current_tid].registers = registers;
            threads[current_tid].vectors = vectors;
            threads[current_tid].flags = flags;
            threads[current_tid].cxx_frames = cxx_frames;
            guest_time_ns = guest_time_ns.saturating_add(slice_steps.max(1));
            wake_kqueue_waiters(&mut threads, &vfs, guest_time_ns);
            wake_run_loop_deadlines(&mut threads, &sync, &foundation, guest_time_ns);
            if matches!(threads[0].state, ThreadState::BlockedOnRunLoop { .. })
                && dispatch_queue
                    .iter()
                    .any(|&(deadline, _)| deadline <= guest_time_ns)
            {
                threads[0].state = ThreadState::Runnable;
            }
            if let Some(io) = interactive.as_deref_mut() {
                if let Some(rx) = io.commands {
                    loop {
                        match rx.try_recv() {
                            Ok(SimulatorCommand::Touch(touch)) => io.pending_taps.push_back(touch),
                            Ok(SimulatorCommand::Text(text)) => io.pending_text.push_back(text),
                            Err(mpsc::TryRecvError::Disconnected) => return Ok(0),
                            Err(mpsc::TryRecvError::Empty) => break,
                        }
                    }
                }
                let has_ready_text =
                    io.pending_taps.is_empty() && !io.pending_text.is_empty() && first_responder.is_some();
                if ((rendered_frame_count > last_touch_frame && !io.pending_taps.is_empty())
                    || (rendered_frame_count >= 1 && has_ready_text))
                    && matches!(threads[0].state, ThreadState::BlockedOnRunLoop { .. })
                {
                    threads[0].state = ThreadState::Runnable;
                }
            }
            let mut next_tid = SyncState::next_runnable(&threads, current_tid);
            if next_tid.is_none()
                && let Some(io) = interactive.as_deref_mut()
                && io.commands.is_some()
                && rendered_frame_count >= 1
                && io.pending_taps.is_empty()
                && (io.pending_text.is_empty() || first_responder.is_none())
                && matches!(threads[0].state, ThreadState::BlockedOnRunLoop { .. })
            {
                std::thread::sleep(std::time::Duration::from_millis(4));
                if let Some(rx) = io.commands {
                    loop {
                        match rx.try_recv() {
                            Ok(SimulatorCommand::Touch(touch)) => io.pending_taps.push_back(touch),
                            Ok(SimulatorCommand::Text(text)) => io.pending_text.push_back(text),
                            Err(mpsc::TryRecvError::Disconnected) => return Ok(0),
                            Err(mpsc::TryRecvError::Empty) => break,
                        }
                    }
                }
                if !io.pending_taps.is_empty()
                    || (!io.pending_text.is_empty() && first_responder.is_some())
                {
                    threads[0].state = ThreadState::Runnable;
                    next_tid = Some(0);
                }
            }
            if next_tid.is_none()
                && let Some(deadline) = threads
                    .iter()
                    .filter_map(|thread| match thread.state {
                        ThreadState::BlockedOnKqueue { .. } => thread.kevent_deadline,
                        ThreadState::BlockedOnRunLoop { run_loop, .. } => {
                            run_loop_wake_date(&sync, &foundation, thread, run_loop)
                        }
                        _ => None,
                    })
                    .chain(
                        matches!(threads[0].state, ThreadState::BlockedOnRunLoop { .. })
                            .then(|| dispatch_queue.iter().map(|&(d, _)| d).min())
                            .flatten(),
                    )
                    .min()
            {
                guest_time_ns = guest_time_ns.max(deadline);
                wake_kqueue_waiters(&mut threads, &vfs, guest_time_ns);
                wake_run_loop_deadlines(&mut threads, &sync, &foundation, guest_time_ns);
                if matches!(threads[0].state, ThreadState::BlockedOnRunLoop { .. })
                    && dispatch_queue
                        .iter()
                        .any(|&(deadline, _)| deadline <= guest_time_ns)
                {
                    threads[0].state = ThreadState::Runnable;
                }
                next_tid = SyncState::next_runnable(&threads, current_tid);
            }
            let Some(next_tid) = next_tid else {
                let summary: Vec<_> = threads
                    .iter()
                    .map(|t| format!("{}={:?}", t.name, t.state))
                    .collect();
                return Err(format!(
                    "No runnable guest threads remain ({}).",
                    summary.join(", ")
                ));
            };
            current_tid = next_tid;
            pc = threads[current_tid].pc;
            sp = threads[current_tid].sp;
            registers = threads[current_tid].registers;
            vectors = threads[current_tid].vectors;
            flags = threads[current_tid].flags.clone();
            cxx_frames = std::mem::take(&mut threads[current_tid].cxx_frames);
            slice_steps = 0;
        }};
    }
    let mut opcode_cache = OpcodeCache::new();
    let cancelled = interactive.as_ref().and_then(|io| io.cancelled);
    for step in 0..step_limit {
        if step.is_multiple_of(4096)
            && cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Ok(0);
        }
        if threads.len() > 1 && slice_steps >= TIME_SLICE_STEPS {
            yield_to_next_thread!();
        }
        slice_steps += 1;
        threads[current_tid].executed_steps += 1;
        if trace_flutter {
            let hit = if Some(pc) == flutter_hooks.trace_notify_created {
                Some("PlatformView::NotifyCreated")
            } else if Some(pc) == flutter_hooks.trace_ios_surface_create {
                Some("IOSSurface::Create")
            } else if Some(pc) == flutter_hooks.trace_noop_gpu_surface {
                Some("IOSSurfaceNoop::CreateGPUSurface")
            } else if Some(pc) == flutter_hooks.trace_animator_begin_frame {
                Some("Animator::BeginFrame")
            } else if Some(pc) == flutter_hooks.trace_animator_render {
                Some("Animator::Render")
            } else if Some(pc) == flutter_hooks.trace_rasterizer_draw {
                Some("Rasterizer::Draw")
            } else {
                None
            };
            if let Some(label) = hit {
                eprintln!("[ycode-trace] {label} tid={}", threads[current_tid].name);
            }
        }
        if flutter_hooks.image_decode == Some(pc)
            && let Some(callback) = flutter_hooks.single_frame_callback
        {
            let read = |addr| guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data));
            let word = |addr| u64_at(read(addr)?, 0).ok();
            // libc++'s std::function wraps a polymorphic callable. Only
            // invoke the known single-frame callback with this convention.
            let functor = word(registers[4].wrapping_add(24)).unwrap_or(0);
            let invoke = word(functor).and_then(|vtable| word(vtable.wrapping_add(48)));
            if trace_flutter {
                eprintln!(
                    "[ycode-trace] image decoder callback recognized={}",
                    invoke == Some(callback)
                );
            }
            if invoke == Some(callback) {
                let bitmap = word(registers[1])
                    .and_then(read)
                    .and_then(|descriptor| {
                        decode_flutter_bitmap(
                            descriptor,
                            read,
                            registers[2] as u32,
                            registers[3] as u32,
                        )
                    });
                let mut image = 0;
                if let Some(bitmap) = bitmap {
                    let bytes = Bitmap::byte_len(bitmap.width, bitmap.height).unwrap();
                    if bitmap_bytes + bytes <= MAX_BITMAP_BYTES {
                        image = heap.alloc(16, 16, true)?;
                        let object = writable_slice(image, 16, &mut threads, &mut heap, &mut data)
                            .ok_or("Could not write the Flutter bitmap object.")?;
                        object[..8].copy_from_slice(&dl_image_vtable_addr.to_le_bytes());
                        object[8..12].copy_from_slice(&1_u32.to_le_bytes());
                        bitmaps.insert(image, bitmap);
                        bitmap_bytes += bytes;
                    }
                }
                if trace_flutter {
                    eprintln!("[ycode-trace] software image object={image:#x}");
                }
                // The callback moves the sk_sp and std::string out of these
                // temporary argument objects before returning.
                sp = sp.checked_sub(48).ok_or("Flutter image callback stack overflow.")?;
                let args = writable_slice(sp, 48, &mut threads, &mut heap, &mut data)
                    .ok_or("Unwritable Flutter image callback stack.")?;
                args.fill(0);
                args[..8].copy_from_slice(&image.to_le_bytes());
                args[32..40].copy_from_slice(&registers[30].to_le_bytes());
                registers[0] = functor;
                registers[1] = sp;
                registers[2] = sp + 8;
                registers[30] = FLUTTER_IMAGE_DECODE_RETURN;
                pc = callback;
                continue;
            }
        }
        if flutter_hooks.is_ready()
            && Some(pc) == flutter_hooks.surface_frame_submit
            && !flutter_captures.contains_key(&current_tid)
        {
            let frame_ptr = registers[0];
            let builder_ptr = guest_bytes_at(
                frame_ptr.wrapping_add(8),
                readable_regions(&text, &threads, &heap, &data),
            )
            .and_then(|b| u64_at(b, 0).ok())
            .unwrap_or(0);
            if trace_flutter {
                eprintln!(
                    "[ycode-trace] SurfaceFrame::Submit tid={} frame={frame_ptr:#x} builder={builder_ptr:#x}",
                    threads[current_tid].name
                );
            }
            if builder_ptr != 0 {
                let (width, height) = guest_bytes_at(
                    builder_ptr.wrapping_add(0x60),
                    readable_regions(&text, &threads, &heap, &data),
                )
                    .and_then(|b| {
                        let l = f32::from_bits(u32_at(b, 0).ok()?);
                        let t = f32::from_bits(u32_at(b, 4).ok()?);
                        let r = f32::from_bits(u32_at(b, 8).ok()?);
                        let bot = f32::from_bits(u32_at(b, 12).ok()?);
                        let w = (r - l).round();
                        let h = (bot - t).round();
                        if w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0 {
                            Some((w.clamp(1.0, 2048.0) as u32, h.clamp(1.0, 4096.0) as u32))
                        } else {
                            None
                        }
                    })
                    .unwrap_or((
                        (screen_width * display_scale) as u32,
                        (screen_height * display_scale) as u32,
                    ));
                let out_slot = sp.wrapping_sub(16);
                if let Some(slot) = writable_slice(out_slot, 16, &mut threads, &mut heap, &mut data)
                {
                    slot.fill(0);
                    flutter_captures.insert(
                        current_tid,
                        FlutterFrameCapture {
                            frame_ptr,
                            out_slot,
                            width,
                            height,
                            saved_sp: sp,
                            saved_registers: registers,
                            saved_vectors: vectors,
                            saved_flags: flags.clone(),
                            canvas: None,
                            nested_dl_lrs: Vec::new(),
                            current_path: Path2D::default(),
                            pending_path: None,
                        },
                    );
                    sp = out_slot;
                    registers[0] = frame_ptr;
                    registers[8] = out_slot;
                    registers[30] = FLUTTER_BUILD_DL_RETURN;
                    pc = flutter_hooks.surface_frame_build_dl.unwrap();
                    continue;
                }
            }
        }
        if pc >= SENTINEL_PC_MIN {
        if pc == FLUTTER_IMAGE_DECODE_RETURN {
            pc = guest_bytes_at(sp + 32, readable_regions(&text, &threads, &heap, &data))
                .and_then(|bytes| u64_at(bytes, 0).ok())
                .ok_or("Missing Flutter image callback return address.")?;
            sp += 48;
            registers[30] = pc;
            continue;
        }
        if (DL_IMAGE_TRAP_BASE..DL_IMAGE_TRAP_BASE + DL_IMAGE_TRAP_COUNT * 8).contains(&pc)
            && (pc - DL_IMAGE_TRAP_BASE).is_multiple_of(8)
        {
            let slot = (pc - DL_IMAGE_TRAP_BASE) / 8;
            let addr = registers[0];
            let bitmap = bitmaps.get(&addr).ok_or("Unknown Flutter bitmap object.")?;
            let result = match slot {
                // Destructor, deleting destructor, and SkRefCnt's dispose.
                0..=2 => {
                    bitmap_bytes -= Bitmap::byte_len(bitmap.width, bitmap.height).unwrap();
                    bitmaps.remove(&addr);
                    heap.free(addr)?;
                    0
                }
                // Empty skia_image, impeller_texture, and optional error.
                3 | 4 | 12 => {
                    let size = match slot {
                        3 => 8,
                        4 => 16,
                        _ => 32,
                    };
                    writable_slice(registers[8], size, &mut threads, &mut heap, &mut data)
                        .ok_or("Unwritable Flutter bitmap virtual result.")?
                        .fill(0);
                    0
                }
                5 => u64::from(bitmap.opaque),
                7 | 11 => 1, // isUIThreadSafe / owning_context (IO)
                8 => u64::from(bitmap.width) | (u64::from(bitmap.height) << 32),
                9 => {
                    registers[1] = u64::from(bitmap.height);
                    u64::from(bitmap.width)
                }
                10 => Bitmap::byte_len(bitmap.width, bitmap.height).unwrap() as u64,
                _ => 0, // isTextureBacked / IsFakeImage
            };
            registers[0] = result;
            pc = registers[30];
            continue;
        }
        if pc == FLUTTER_BUILD_DL_RETURN {
            let dl_ptr = flutter_captures
                .get(&current_tid)
                .and_then(|cap| {
                    guest_bytes_at(cap.out_slot, readable_regions(&text, &threads, &heap, &data))
                        .and_then(|b| u64_at(b, 0).ok())
                })
                .unwrap_or(0);
            if dl_ptr != 0 {
                if let Some(cap) = flutter_captures.get_mut(&current_tid) {
                    cap.canvas = Some(SoftwareCanvas::new(cap.width, cap.height));
                }
                registers[0] = dl_ptr;
                registers[1] = dl_op_receiver_addr;
                registers[30] = FLUTTER_DISPATCH_DL_RETURN;
                pc = flutter_hooks.display_list_dispatch.unwrap();
                continue;
            } else if let Some(cap) = flutter_captures.remove(&current_tid) {
                sp = cap.saved_sp;
                registers = cap.saved_registers;
                vectors = cap.saved_vectors;
                flags = cap.saved_flags;
                registers[0] = 1;
                pc = registers[30];
                continue;
            }
        }
        if pc == FLUTTER_NESTED_DL_RETURN
            && let Some(cap) = flutter_captures.get_mut(&current_tid)
            && let Some(saved_lr) = cap.nested_dl_lrs.pop()
        {
            if let Some(canvas) = cap.canvas.as_mut() {
                canvas.end_nested_display_list();
            }
            pc = saved_lr;
            continue;
        }
        if pc == FLUTTER_DISPATCH_PATH_RETURN
            && let Some(cap) = flutter_captures.get_mut(&current_tid)
            && let Some(job) = cap.pending_path.take()
        {
            if let Some(canvas) = cap.canvas.as_mut() {
                match job.action {
                    PendingPathAction::DrawPath => canvas.draw_path(&cap.current_path),
                    PendingPathAction::DrawShadow {
                        color,
                        elevation,
                        dpr,
                    } => canvas.draw_shadow(&cap.current_path, color, elevation, dpr),
                    PendingPathAction::ClipPath { is_difference } => {
                        if !is_difference {
                            // Conservative bounding-box clip for clipPath.
                            let mut min_x = f32::INFINITY;
                            let mut min_y = f32::INFINITY;
                            let mut max_x = f32::NEG_INFINITY;
                            let mut max_y = f32::NEG_INFINITY;
                            for seg in &cap.current_path.segments {
                                let pts: &[(f32, f32)] = match *seg {
                                    simulator_canvas::PathSegment::MoveTo(x, y)
                                    | simulator_canvas::PathSegment::LineTo(x, y) => &[(x, y)],
                                    simulator_canvas::PathSegment::QuadTo(cx, cy, x, y) => {
                                        &[(cx, cy), (x, y)]
                                    }
                                    simulator_canvas::PathSegment::CubicTo(
                                        c1x,
                                        c1y,
                                        c2x,
                                        c2y,
                                        x,
                                        y,
                                    ) => &[(c1x, c1y), (c2x, c2y), (x, y)],
                                    simulator_canvas::PathSegment::Close => &[],
                                };
                                for &(px, py) in pts {
                                    min_x = min_x.min(px);
                                    min_y = min_y.min(py);
                                    max_x = max_x.max(px);
                                    max_y = max_y.max(py);
                                }
                            }
                            if min_x.is_finite()
                                && min_y.is_finite()
                                && max_x > min_x
                                && max_y > min_y
                            {
                                canvas.clip_rect(
                                    Rect {
                                        left: min_x,
                                        top: min_y,
                                        right: max_x,
                                        bottom: max_y,
                                    },
                                    false,
                                );
                            }
                        }
                    }
                }
            }
            cap.current_path.clear();
            pc = job.saved_lr;
            continue;
        }
        if pc == FLUTTER_DISPATCH_DL_RETURN
            && let Some(cap) = flutter_captures.remove(&current_tid)
        {
            if let Some(slot) =
                writable_slice(cap.frame_ptr, 2, &mut threads, &mut heap, &mut data)
            {
                slot[0] = 1; // submitted_ = true
                slot[1] = 1; // encoded_ = true
            }
            if let Some(canvas) = cap.canvas {
                rendered_frame_count += 1;
                let frame = canvas.into_frame(rendered_frame_count);
                if let Some(io) = interactive.as_deref_mut()
                    && (io.on_frame)(frame, io.pending_taps.is_empty() && io.pending_text.is_empty())
                {
                    return Ok(0);
                }
            }
            sp = cap.saved_sp;
            registers = cap.saved_registers;
            vectors = cap.saved_vectors;
            flags = cap.saved_flags;
            registers[0] = 1;
            pc = registers[30];
            continue;
        }
        if (DL_PATH_TRAP_BASE..DL_PATH_TRAP_BASE + DL_PATH_TRAP_COUNT * 8).contains(&pc)
            && (pc - DL_PATH_TRAP_BASE).is_multiple_of(8)
        {
            let slot = (pc - DL_PATH_TRAP_BASE) / 8;
            let read_pt = |addr: u64| -> Option<(f32, f32)> {
                let bytes = guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))?;
                Some((
                    f32::from_bits(u32_at(bytes, 0).ok()?),
                    f32::from_bits(u32_at(bytes, 4).ok()?),
                ))
            };
            let mut ret_val = 0_u64;
            match slot {
                4 => {
                    // SetPathInfo(FillType, bool is_convex)
                    let rule = if (registers[1] as u32) == 1 {
                        FillRule::EvenOdd
                    } else {
                        FillRule::NonZero
                    };
                    if let Some(cap) = flutter_captures.get_mut(&current_tid) {
                        cap.current_path.fill_rule = Some(rule);
                    }
                }
                5 => {
                    // MoveTo(const Point&, bool)
                    if let Some((x, y)) = read_pt(registers[1])
                        && let Some(cap) = flutter_captures.get_mut(&current_tid)
                    {
                        cap.current_path.move_to(x, y);
                    }
                }
                6 => {
                    // LineTo(const Point&)
                    if let Some((x, y)) = read_pt(registers[1])
                        && let Some(cap) = flutter_captures.get_mut(&current_tid)
                    {
                        cap.current_path.line_to(x, y);
                    }
                }
                7 => {
                    // QuadTo(const Point& cp, const Point& p2)
                    if let (Some((cx, cy)), Some((x, y))) =
                        (read_pt(registers[1]), read_pt(registers[2]))
                        && let Some(cap) = flutter_captures.get_mut(&current_tid)
                    {
                        cap.current_path.quad_to(cx, cy, x, y);
                    }
                }
                8 => {
                    // ConicTo -> return false (0) so Flutter subdivides into QuadTo calls.
                    ret_val = 0;
                }
                9 => {
                    // CubicTo(const Point& cp1, const Point& cp2, const Point& p3)
                    if let (Some((c1x, c1y)), Some((c2x, c2y)), Some((x, y))) = (
                        read_pt(registers[1]),
                        read_pt(registers[2]),
                        read_pt(registers[3]),
                    ) && let Some(cap) = flutter_captures.get_mut(&current_tid)
                    {
                        cap.current_path.cubic_to(c1x, c1y, c2x, c2y, x, y);
                    }
                }
                10 => {
                    // Close()
                    if let Some(cap) = flutter_captures.get_mut(&current_tid) {
                        cap.current_path.close();
                    }
                }
                _ => {}
            }
            registers[0] = ret_val;
            pc = registers[30];
            continue;
        }
        if (DL_OP_TRAP_BASE..DL_OP_TRAP_BASE + DL_OP_TRAP_COUNT * 8).contains(&pc)
            && (pc - DL_OP_TRAP_BASE).is_multiple_of(8)
        {
            let slot = (pc - DL_OP_TRAP_BASE) / 8;
            let f_arg = |idx: usize| f32::from_le_bytes(vectors[idx][..4].try_into().unwrap());
            let regions_read_f32s = |addr: u64, count: usize| -> Option<Vec<f32>> {
                let bytes = guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))?;
                let mut out = Vec::with_capacity(count);
                for i in 0..count {
                    out.push(f32::from_bits(u32_at(bytes, i * 4).ok()?));
                }
                Some(out)
            };
            let read_dl_color = |addr: u64| -> Option<RgbaColor> {
                let v = regions_read_f32s(addr, 4)?;
                Some(RgbaColor::from_dl_argb_f32(v[0], v[1], v[2], v[3]))
            };
            let read_rect_f = |addr: u64| -> Option<Rect> {
                let v = regions_read_f32s(addr, 4)?;
                Some(Rect {
                    left: v[0],
                    top: v[1],
                    right: v[2],
                    bottom: v[3],
                })
            };
            let read_rrect_f = |addr: u64| -> Option<RoundRect> {
                let v = regions_read_f32s(addr, 12)?;
                Some(RoundRect {
                    rect: Rect {
                        left: v[0],
                        top: v[1],
                        right: v[2],
                        bottom: v[3],
                    },
                    tl: (v[4], v[5]),
                    tr: (v[6], v[7]),
                    bl: (v[8], v[9]),
                    br: (v[10], v[11]),
                })
            };
            let mut jumped = false;
            match slot {
                1 => {
                    // setDrawStyle(DlDrawStyle)
                    let style = if (registers[1] as u32) == 1 {
                        DrawStyle::Stroke
                    } else {
                        DrawStyle::Fill
                    };
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.set_draw_style(style);
                    }
                }
                2 => {
                    // setColor(DlColor) -- passed by pointer in x1
                    if let Some(color) = read_dl_color(registers[1])
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.set_color(color);
                    }
                }
                3 => {
                    // setStrokeWidth(float)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.set_stroke_width(f_arg(0));
                    }
                }
                10 => {
                    // setBlendMode(BlendMode)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.set_blend_mode(registers[1] as u8);
                    }
                }
                7 => {
                    // setColorSource(const DlColorSource*)
                    let gradient = guest_bytes_at(
                        registers[1],
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|bytes| read_flutter_gradient(bytes, &flutter_hooks.gradient_vtables));
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|capture| capture.canvas.as_mut())
                    {
                        canvas.set_gradient(gradient);
                    }
                }
                13 | 14 => {
                    // save() / save(uint32_t)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.save();
                    }
                }
                15 | 16 | 18 => {
                    // SaveLayerOptions is passed indirectly even on the
                    // by-value overloads because it has a C++ copy constructor.
                    let flags = guest_bytes_at(
                        registers[2],
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|bytes| u32_at(bytes, 0).ok())
                    .unwrap_or(0);
                    let with_attributes = flags & 1 != 0;
                    let caller_bounds = flags & (1 << 2) != 0;
                    let unbounded_content = flags & (1 << 5) != 0;
                    let has_bounds = registers[1] != 0
                        && (slot == 18 || caller_bounds || !unbounded_content);
                    let bounds = has_bounds
                        .then(|| read_rect_f(registers[1]))
                        .flatten();
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.save_layer(bounds, with_attributes)?;
                    }
                }
                17 => {
                    // restore()
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.restore();
                    }
                }
                19 => {
                    // translate(tx, ty)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.translate(f_arg(0), f_arg(1));
                    }
                }
                20 => {
                    // scale(sx, sy)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.scale(f_arg(0), f_arg(1));
                    }
                }
                21 => {
                    // rotate(degrees)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.rotate(f_arg(0));
                    }
                }
                22 => {
                    // skew(sx, sy)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.skew(f_arg(0), f_arg(1));
                    }
                }
                23 => {
                    // transform2DAffine(mxx, mxy, mxt, myx, myy, myt)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.transform_2d_affine(
                            f_arg(0),
                            f_arg(1),
                            f_arg(2),
                            f_arg(3),
                            f_arg(4),
                            f_arg(5),
                        );
                    }
                }
                24 => {
                    // transformFullPerspective(mxx, mxy, mxz, mxt, myx, myy, myz, myt, ...)
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.transform_2d_affine(
                            f_arg(0),
                            f_arg(1),
                            f_arg(3),
                            f_arg(4),
                            f_arg(5),
                            f_arg(7),
                        );
                    }
                }
                25 => {
                    // transformReset()
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.transform_reset();
                    }
                }
                26 | 27 => {
                    // clipRect / clipOval
                    // Flutter DlClipOp defines Difference as 0 and Intersect as 1.
                    let is_diff = (registers[2] as u32) == 0;
                    if let Some(rect) = read_rect_f(registers[1])
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.clip_rect(rect, is_diff);
                    }
                }
                28 | 29 => {
                    // clipRoundRect / clipRoundSuperellipse
                    let is_diff = (registers[2] as u32) == 0;
                    if let Some(rect) = read_rect_f(registers[1])
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.clip_rect(rect, is_diff);
                    }
                }
                30 => {
                    // clipPath(const DlPath&, DlClipOp, bool)
                    if let Some(dispatch) = flutter_hooks.dl_path_dispatch
                        && let Some(cap) = flutter_captures.get_mut(&current_tid)
                        && cap.pending_path.is_none()
                    {
                        cap.current_path.clear();
                        cap.pending_path = Some(PendingPathOp {
                            saved_lr: registers[30],
                            action: PendingPathAction::ClipPath {
                                is_difference: (registers[2] as u32) == 0,
                            },
                        });
                        registers[0] = registers[1];
                        registers[1] = dl_path_receiver_addr;
                        registers[30] = FLUTTER_DISPATCH_PATH_RETURN;
                        pc = dispatch;
                        jumped = true;
                    }
                }
                31 => {
                    // drawColor(DlColor, BlendMode)
                    if let Some(color) = read_dl_color(registers[1])
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_color(color, registers[2] as u8);
                    }
                }
                32 => {
                    // drawPaint()
                    if let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_paint();
                    }
                }
                33 | 34 => {
                    // drawLine / drawDashedLine
                    if let (Some(p0), Some(p1)) = (
                        regions_read_f32s(registers[1], 2),
                        regions_read_f32s(registers[2], 2),
                    ) && let Some(canvas) = flutter_captures
                        .get_mut(&current_tid)
                        .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_line(p0[0], p0[1], p1[0], p1[1]);
                    }
                }
                35 => {
                    // drawRect(const Rect&)
                    if let Some(rect) = read_rect_f(registers[1])
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_rect(rect);
                    }
                }
                36 => {
                    // drawOval(const Rect&)
                    if let Some(rect) = read_rect_f(registers[1])
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_oval(rect);
                    }
                }
                37 => {
                    // drawCircle(const Point&, float radius)
                    if let Some(pt) = regions_read_f32s(registers[1], 2)
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_circle(pt[0], pt[1], f_arg(0));
                    }
                }
                38 | 40 => {
                    // drawRoundRect / drawRoundSuperellipse
                    if let Some(rr) = read_rrect_f(registers[1])
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_round_rect(rr);
                    }
                }
                39 => {
                    // drawDiffRoundRect(outer, inner)
                    if let (Some(outer), Some(inner)) =
                        (read_rrect_f(registers[1]), read_rrect_f(registers[2]))
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_diff_round_rect(outer, inner);
                    }
                }
                41 => {
                    // drawPath(const DlPath&)
                    if let Some(dispatch) = flutter_hooks.dl_path_dispatch
                        && let Some(cap) = flutter_captures.get_mut(&current_tid)
                        && cap.pending_path.is_none()
                    {
                        cap.current_path.clear();
                        cap.pending_path = Some(PendingPathOp {
                            saved_lr: registers[30],
                            action: PendingPathAction::DrawPath,
                        });
                        registers[0] = registers[1];
                        registers[1] = dl_path_receiver_addr;
                        registers[30] = FLUTTER_DISPATCH_PATH_RETURN;
                        pc = dispatch;
                        jumped = true;
                    }
                }
                42 => {
                    // drawArc(const Rect&, start, sweep, useCenter)
                    if let Some(oval) = read_rect_f(registers[1])
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|c| c.canvas.as_mut())
                    {
                        canvas.draw_arc(oval, f_arg(0), f_arg(1), (registers[2] & 1) != 0);
                    }
                }
                45..=48 => {
                    // Image operations pass the sk_sp by address.
                    let image = guest_bytes_at(
                        registers[1],
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|bytes| u64_at(bytes, 0).ok());
                    if let Some(bitmap) = image.and_then(|image| bitmaps.get(&image))
                        && let Some(canvas) = flutter_captures
                            .get_mut(&current_tid)
                            .and_then(|capture| capture.canvas.as_mut())
                    {
                        if slot == 45 {
                            if let Some(point) = regions_read_f32s(registers[2], 2) {
                                canvas.draw_bitmap(
                                    bitmap,
                                    bitmap.bounds(),
                                    Rect {
                                        left: point[0],
                                        top: point[1],
                                        right: point[0] + bitmap.width as f32,
                                        bottom: point[1] + bitmap.height as f32,
                                    },
                                    BitmapOptions {
                                        linear: registers[3] as u32 != 0,
                                        strict: false,
                                        with_attributes: registers[4] & 1 != 0,
                                        tint: None,
                                    },
                                );
                            }
                        } else if slot == 46 {
                            if let (Some(src), Some(dst)) =
                                (read_rect_f(registers[2]), read_rect_f(registers[3]))
                            {
                                canvas.draw_bitmap(
                                    bitmap,
                                    src,
                                    dst,
                                    BitmapOptions {
                                        linear: registers[4] as u32 != 0,
                                        strict: registers[6] as u32 == 0,
                                        with_attributes: registers[5] & 1 != 0,
                                        tint: None,
                                    },
                                );
                            }
                        } else if slot == 47 {
                            // drawImageNine takes a four-i32 source rectangle.
                            let center = guest_bytes_at(
                                registers[2],
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .and_then(|bytes| {
                                let edge = |offset| Some(u32_at(bytes, offset).ok()? as i32 as f32);
                                Some(Rect {
                                    left: edge(0)?,
                                    top: edge(4)?,
                                    right: edge(8)?,
                                    bottom: edge(12)?,
                                })
                            });
                            if let (Some(center), Some(dst)) = (center, read_rect_f(registers[3])) {
                                canvas.draw_bitmap_nine(
                                    bitmap,
                                    center,
                                    dst,
                                    BitmapOptions {
                                        linear: registers[4] as u32 != 0,
                                        strict: true,
                                        with_attributes: registers[5] & 1 != 0,
                                        tint: None,
                                    },
                                );
                            }
                        } else {
                            // drawAtlas receives a cull hint on the stack
                            // followed by the render-with-attributes flag.
                            let with_attributes = guest_bytes_at(
                                sp.wrapping_add(8),
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .and_then(|bytes| bytes.first())
                            .is_some_and(|flag| flag & 1 != 0);
                            let count = (registers[5] as i32).clamp(0, 65_536) as u64;
                            for index in 0..count {
                                let Some(xform) = regions_read_f32s(
                                    registers[2].wrapping_add(index * 16),
                                    4,
                                ) else {
                                    break;
                                };
                                let Some(src) = read_rect_f(registers[3].wrapping_add(index * 16))
                                else {
                                    break;
                                };
                                let tint = if registers[4] == 0 {
                                    None
                                } else {
                                    let Some(color) =
                                        read_dl_color(registers[4].wrapping_add(index * 20))
                                    else {
                                        break;
                                    };
                                    Some((color, registers[6] as u8))
                                };
                                canvas.draw_atlas_sprite(
                                    bitmap,
                                    src,
                                    Affine2D {
                                        a: xform[0],
                                        b: xform[1],
                                        c: -xform[1],
                                        d: xform[0],
                                        tx: xform[2],
                                        ty: xform[3],
                                    },
                                    BitmapOptions {
                                        linear: registers[7] as u32 != 0,
                                        strict: true,
                                        with_attributes,
                                        tint,
                                    },
                                );
                            }
                        }
                    }
                }
                49 => {
                    // drawDisplayList(sk_sp<DisplayList>, float opacity)
                    let child_dl = guest_bytes_at(
                        registers[1],
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|b| u64_at(b, 0).ok())
                    .unwrap_or(0);
                    let opacity = f_arg(0);
                    if child_dl != 0
                        && let Some(dispatch) = flutter_hooks.display_list_dispatch
                        && let Some(cap) = flutter_captures.get_mut(&current_tid)
                        && cap.nested_dl_lrs.len() < 32
                    {
                        if let Some(canvas) = cap.canvas.as_mut() {
                            canvas.begin_nested_display_list(opacity)?;
                        }
                        cap.nested_dl_lrs.push(registers[30]);
                        registers[0] = child_dl;
                        registers[1] = dl_op_receiver_addr;
                        registers[30] = FLUTTER_NESTED_DL_RETURN;
                        pc = dispatch;
                        jumped = true;
                    }
                }
                51 => {
                    // drawTextFrame(const shared_ptr<TextFrame>&, float x, float y)
                    let origin_x = f_arg(0);
                    let origin_y = f_arg(1);
                    let regions = readable_regions(&text, &threads, &heap, &data);
                    let read_u64_mem = |addr: u64| -> Option<u64> {
                        let b = guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))?;
                        u64_at(b, 0).ok()
                    };
                    let text_frame = read_u64_mem(registers[1]).unwrap_or(0);
                    if text_frame != 0 {
                        let runs_begin = read_u64_mem(text_frame).unwrap_or(0);
                        let runs_end = read_u64_mem(text_frame.wrapping_add(8)).unwrap_or(0);
                        let _ = regions;
                        let catalog = fonts.get_or_insert_with(crate::simulator_fonts::discover);
                        if !catalog.is_empty() && runs_end > runs_begin {
                            let mut glyphs_to_draw = Vec::new();
                            let mut run_addr = runs_begin;
                            let mut run_guard = 0usize;
                            while run_addr.wrapping_add(0x50) <= runs_end && run_guard < 128 {
                                run_guard += 1;
                                let typeface_ptr =
                                    read_u64_mem(run_addr.wrapping_add(0x08)).unwrap_or(0);
                                let point_size = guest_bytes_at(
                                    run_addr.wrapping_add(0x18),
                                    readable_regions(&text, &threads, &heap, &data),
                                )
                                .and_then(|b| u32_at(b, 0).ok())
                                .map(f32::from_bits)
                                .unwrap_or(14.0);
                                let mut font_idx = 0usize;
                                let mut variations = BTreeMap::new();
                                if typeface_ptr != 0 {
                                    let sk_typeface =
                                        read_u64_mem(typeface_ptr.wrapping_add(0x08)).unwrap_or(0);
                                    if sk_typeface != 0 {
                                        let ct_font =
                                            read_u64_mem(sk_typeface.wrapping_add(0x30))
                                                .unwrap_or(0);
                                        if let Some(SyntheticObjectKind::Font {
                                            index,
                                            variations: vars,
                                            ..
                                        }) = foundation.objects.get(&ct_font).map(|o| &o.kind)
                                            && *index < catalog.len()
                                        {
                                            font_idx = *index;
                                            variations = vars.clone();
                                        }
                                    }
                                }
                                let gp_begin =
                                    read_u64_mem(run_addr.wrapping_add(0x30)).unwrap_or(0);
                                let gp_end = read_u64_mem(run_addr.wrapping_add(0x38)).unwrap_or(0);
                                let mut gp_addr = gp_begin;
                                let mut glyph_guard = 0usize;
                                while gp_addr.wrapping_add(12) <= gp_end && glyph_guard < 4096 {
                                    glyph_guard += 1;
                                    if let Some(b) = guest_bytes_at(
                                        gp_addr,
                                        readable_regions(&text, &threads, &heap, &data),
                                    ) && b.len() >= 12
                                    {
                                        let glyph_id = u16::from_le_bytes([b[0], b[1]]);
                                        let gx = f32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                                        let gy = f32::from_le_bytes([b[8], b[9], b[10], b[11]]);
                                        glyphs_to_draw.push((
                                            font_idx,
                                            variations.clone(),
                                            point_size,
                                            glyph_id,
                                            origin_x + gx,
                                            origin_y + gy,
                                        ));
                                    }
                                    gp_addr = gp_addr.wrapping_add(12);
                                }
                                run_addr = run_addr.wrapping_add(0x50);
                            }
                            if let Some(canvas) = flutter_captures
                                .get_mut(&current_tid)
                                .and_then(|c| c.canvas.as_mut())
                            {
                                for (font_idx, vars, point_size, glyph_id, gx, gy) in
                                    glyphs_to_draw
                                {
                                    canvas.draw_glyph(
                                        &catalog[font_idx],
                                        &vars,
                                        point_size,
                                        glyph_id,
                                        gx,
                                        gy,
                                    );
                                }
                            }
                        }
                    }
                }
                52 => {
                    // drawShadow(const DlPath&, DlColor, float elevation, bool transparent, float dpr)
                    if let Some(dispatch) = flutter_hooks.dl_path_dispatch
                        && let Some(color) = read_dl_color(registers[2])
                        && let Some(cap) = flutter_captures.get_mut(&current_tid)
                        && cap.pending_path.is_none()
                    {
                        cap.current_path.clear();
                        cap.pending_path = Some(PendingPathOp {
                            saved_lr: registers[30],
                            action: PendingPathAction::DrawShadow {
                                color,
                                elevation: f_arg(0),
                                dpr: f_arg(1),
                            },
                        });
                        registers[0] = registers[1];
                        registers[1] = dl_path_receiver_addr;
                        registers[30] = FLUTTER_DISPATCH_PATH_RETURN;
                        pc = dispatch;
                        jumped = true;
                    }
                }
                _ => {}
            }
            if !jumped {
                pc = registers[30];
            }
            continue;
        }
        if pc == THREAD_EXIT_RETURN {
            let exit_val = registers[0];
            let finished_handle = threads[current_tid].handle;
            threads[current_tid].state = ThreadState::Exited(exit_val);
            jump_buffers.retain(|(id, _), _| *id != current_tid);
            let mut join_writes = Vec::new();
            for thread in &mut threads {
                if let ThreadState::BlockedOnJoin {
                    target,
                    retval_out,
                    return_pc,
                } = thread.state
                    && target == finished_handle
                {
                    if retval_out != 0 {
                        join_writes.push(retval_out);
                    }
                    thread.registers[0] = 0;
                    thread.pc = return_pc;
                    thread.state = ThreadState::Runnable;
                }
            }
            for addr in join_writes {
                if let Some(slot) = writable_slice(addr, 8, &mut threads, &mut heap, &mut data) {
                    slot.copy_from_slice(&exit_val.to_le_bytes());
                }
            }
            yield_to_next_thread!();
            continue;
        }
        if pc == BLOCK_HELPER_RETURN {
            let (return_pc, result) = block_helpers
                .get_mut(&current_tid)
                .and_then(Vec::pop)
                .ok_or("Unexpected guest block helper return.")?;
            registers[0] = match result {
                BlockHelperResult::Copy { block, destination } => {
                    if let Some(destination) = destination {
                        store_block_capture(
                            destination,
                            block,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )?;
                    }
                    block
                }
                BlockHelperResult::Dispose(block) => {
                    heap.free(block)?;
                    0
                }
                BlockHelperResult::DispatchAsync { block, deadline } => {
                    dispatch_queue.push((deadline, block));
                    if deadline <= guest_time_ns
                        && matches!(threads[0].state, ThreadState::BlockedOnRunLoop { .. })
                    {
                        threads[0].state = ThreadState::Runnable;
                    }
                    0
                }
            };
            pc = return_pc;
            continue;
        }
        if pc == DISPATCH_BLOCK_RETURN {
            let block = dispatch_active
                .pop()
                .ok_or("Unexpected dispatch block completion.")?;
            if let Some(count) = block_references.get_mut(&block) {
                *count -= 1;
                if *count == 0 {
                    block_references.remove(&block);
                    let memory = |address| {
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                    };
                    let bytes = memory(block).ok_or("Unmapped dispatched guest block.")?;
                    if u32_at(bytes, 8)? & BLOCK_HAS_COPY_DISPOSE != 0 {
                        let descriptor = memory(u64_at(bytes, 24)?)
                            .ok_or("Unmapped guest block descriptor.")?;
                        let helper = u64_at(descriptor, 24)?;
                        block_helpers
                            .entry(current_tid)
                            .or_default()
                            .push((MAIN_EVENT_LOOP_RETURN, BlockHelperResult::Dispose(block)));
                        registers[0] = block;
                        registers[30] = BLOCK_HELPER_RETURN;
                        pc = helper;
                        continue;
                    }
                    heap.free(block)?;
                }
            }
            pc = MAIN_EVENT_LOOP_RETURN;
            continue;
        }
        if pc == CF_ARRAY_CALLBACK_RETURN {
            let frames = array_callbacks
                .get_mut(&current_tid)
                .ok_or("Unexpected CFArray callback return.")?;
            let frame = frames
                .last_mut()
                .ok_or("Unexpected CFArray callback return.")?;
            if let Some(item) = frame.remaining.pop_front() {
                registers[0] = item;
                registers[1] = frame.context;
                registers[30] = CF_ARRAY_CALLBACK_RETURN;
                pc = frame.callback;
            } else {
                pc = frame.return_pc;
                frames.pop();
            }
            continue;
        }
        if pc == SWIFT_CONTINUATION_RETURN {
            pc = swift.resume(&mut SwiftCall {
                name: "",
                x: &mut registers,
                v: &mut vectors,
                sp,
                tid: current_tid,
                host: &mut SwiftGuest {
                    text: &text,
                    threads: &mut threads,
                    heap: &mut heap,
                    data: &mut data,
                },
            })?;
            if pc == HOST_RETURN {
                return Ok(registers[0]);
            }
            continue;
        }
        if pc == QSORT_COMPARE_RETURN {
            let cmp = registers[0] as i32;
            let mut frame = threads[current_tid]
                .qsort_frames
                .pop()
                .ok_or("Unexpected qsort continuation return.")?;
            let next = frame.advance(cmp, |a, b, width| {
                let bytes_a = guest_bytes_at(a, readable_regions(&text, &threads, &heap, &data))
                    .and_then(|s| s.get(..width))
                    .ok_or("Guest qsort read out of bounds.")?
                    .to_vec();
                let bytes_b = guest_bytes_at(b, readable_regions(&text, &threads, &heap, &data))
                    .and_then(|s| s.get(..width))
                    .ok_or("Guest qsort read out of bounds.")?
                    .to_vec();
                writable_slice(a, width, &mut threads, &mut heap, &mut data)
                    .ok_or("Guest qsort write out of bounds.")?
                    .copy_from_slice(&bytes_b);
                writable_slice(b, width, &mut threads, &mut heap, &mut data)
                    .ok_or("Guest qsort write out of bounds.")?
                    .copy_from_slice(&bytes_a);
                Ok(())
            })?;
            if let Some((arg_a, arg_b)) = next {
                let compar = frame.compar;
                threads[current_tid].qsort_frames.push(frame);
                registers[0] = arg_a;
                registers[1] = arg_b;
                registers[30] = QSORT_COMPARE_RETURN;
                pc = compar;
            } else {
                registers[0] = 0;
                pc = frame.return_pc;
            }
            continue;
        }
        if pc == HOST_CONTINUATION_RETURN {
            let (object, mut remaining, return_pc) = cxx_frames
                .pop()
                .ok_or("Unexpected host continuation return.")?;
            if let Some(next_ctor) = remaining.pop() {
                cxx_frames.push((object, remaining, return_pc));
                registers[0] = object;
                registers[30] = HOST_CONTINUATION_RETURN;
                pc = next_ctor;
            } else {
                registers[0] = object;
                if return_pc == image.entry {
                    registers[1] = arguments[1];
                    registers[30] = HOST_RETURN;
                }
                pc = return_pc;
            }
            continue;
        }
        if pc == DELEGATE_INIT_RETURN {
            app_delegate = registers[0];
            let (class, _) = *objects
                .live
                .get(&app_delegate)
                .ok_or("The guest application delegate did not initialize a live guest object.")?;
            let memory =
                |address| guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data));
            let parent_lookup = |class| {
                guest_superclass(class, memory, &pointer_imports, &binding_libraries, &libraries)
            };
            launch_callback = inherited_guest_method(
                class,
                b"application:didFinishLaunchingWithOptions:",
                &classes,
                memory,
                parent_lookup,
            )?;
            if launch_callback.is_none() {
                return Err(
                    "The guest application delegate implements no application:didFinishLaunchingWithOptions: callback."
                        .into(),
                );
            }
            // UIKit prepares the storyboard before calling the delegate's launch callback.
            let storyboard_class = executable
                .and_then(Path::parent)
                .zip(info_plist.as_ref())
                .map(|(dir, plist)| simulator_nib::main_storyboard_controller_class(dir, plist))
                .transpose()?
                .flatten();
            let Some(vc_class_name) = storyboard_class else {
                pc = DELEGATE_WINDOW_RETURN;
                continue;
            };
            let (&vc_class, vc_record) = classes
                .iter()
                .find(|(_, class)| {
                    class.name == vc_class_name.as_bytes()
                        || simulator_strings::display_class_name(&class.name)
                            == vc_class_name.as_bytes()
                })
                .ok_or_else(|| {
                    format!("Main storyboard root class {vc_class_name} is not registered.")
                })?;
            let mut ctors = Vec::new();
            let mut cur = vc_class;
            for _ in 0..256 {
                let Some(rec) = classes.get(&cur) else {
                    break;
                };
                if let Some((_, addr)) = guest_class_method(rec, b".cxx_construct", memory)? {
                    ctors.push(addr);
                }
                let Some(next) = parent_lookup(cur)? else {
                    break;
                };
                cur = next;
            }
            let (init_sel, init_method) = guest_class_method(vc_record, b"initWithCoder:", memory)?
                .ok_or_else(|| format!("{vc_class_name} has no initWithCoder: method."))?;
            let allocation = objects.allocate(vc_class, &classes, memory, parent_lookup)?;
            let vc_address = allocation.address;
            data.push(allocation);
            root_view_controller = Some(vc_address);
            if let Some(first_ctor) = ctors.pop() {
                cxx_frames.push((vc_address, ctors, STORYBOARD_INIT_CODER_RETURN));
                registers[0] = vc_address;
                registers[1] = init_sel;
                registers[2] = 0;
                registers[30] = HOST_CONTINUATION_RETURN;
                pc = first_ctor;
            } else {
                registers[0] = vc_address;
                registers[1] = init_sel;
                registers[2] = 0;
                registers[30] = STORYBOARD_VIEW_INIT_RETURN;
                pc = init_method;
            }
            continue;
        }
        if pc == STORYBOARD_INIT_CODER_RETURN {
            let vc_address = root_view_controller.ok_or("Missing storyboard view controller.")?;
            let (vc_class, _) = objects.live[&vc_address];
            let memory =
                |address| guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data));
            let (init_sel, init_method) =
                guest_class_method(&classes[&vc_class], b"initWithCoder:", memory)?
                    .ok_or("Storyboard view controller has no initWithCoder: method.")?;
            registers[0] = vc_address;
            registers[1] = init_sel;
            registers[2] = 0;
            registers[30] = STORYBOARD_VIEW_INIT_RETURN;
            pc = init_method;
            continue;
        }
        if pc == STORYBOARD_VIEW_INIT_RETURN {
            let vc_address = registers[0];
            let &(vc_class, _) = objects
                .live
                .get(&vc_address)
                .ok_or("Storyboard view controller initWithCoder: did not return a live object.")?;
            root_view_controller = Some(vc_address);
            let memory =
                |address| guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data));
            let parent_lookup = |class| {
                guest_superclass(class, memory, &pointer_imports, &binding_libraries, &libraries)
            };
            if let Some((selector, method)) = inherited_guest_method(
                vc_class,
                b"awakeFromNib",
                &classes,
                memory,
                parent_lookup,
            )? {
                registers[0] = vc_address;
                registers[1] = selector;
                registers[30] = STORYBOARD_AWAKE_RETURN;
                pc = method;
                continue;
            }
            pc = STORYBOARD_AWAKE_RETURN;
        }
        if pc == STORYBOARD_AWAKE_RETURN {
            let &(class, _) = objects
                .live
                .get(&app_delegate)
                .ok_or("The guest application delegate was deallocated during launch.")?;
            let memory =
                |address| guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data));
            let parent_lookup = |class| {
                guest_superclass(class, memory, &pointer_imports, &binding_libraries, &libraries)
            };
            let setter = inherited_guest_method(
                class,
                b"setWindow:",
                &classes,
                memory,
                parent_lookup,
            )?;
            let window = foundation.singleton(|s| &mut s.key_window, SyntheticObjectKind::Window)?;
            if let Some((selector, method)) = setter {
                registers[0] = app_delegate;
                registers[1] = selector;
                registers[2] = window;
                registers[30] = DELEGATE_WINDOW_RETURN;
                pc = method;
                continue;
            }
            pc = DELEGATE_WINDOW_RETURN;
        }
        if pc == DELEGATE_WINDOW_RETURN {
            let (selector, method) = launch_callback
                .take()
                .ok_or("Missing guest application launch callback.")?;
            let app = foundation.singleton(
                |s| &mut s.shared_application,
                SyntheticObjectKind::Application,
            )?;
            registers[0] = app_delegate;
            registers[1] = selector;
            registers[2] = app;
            registers[3] = 0;
            registers[30] = DELEGATE_DID_FINISH_LAUNCHING_RETURN;
            pc = method;
            continue;
        }
        if pc == DELEGATE_DID_FINISH_LAUNCHING_RETURN {
            if (registers[0] & 0xff) == 0 {
                return Err(
                    "The guest application delegate returned NO from application:didFinishLaunchingWithOptions:."
                        .into(),
                );
            }
            if root_view_controller.is_none() {
                return Err(
                    "The guest application delegate finished launching (returned YES). No main storyboard was found."
                        .into(),
                );
            }
            pc = ROOT_VIEW_LIFECYCLE_RETURN;
        }
        if pc == ROOT_VIEW_LIFECYCLE_RETURN {
            let vc_address = root_view_controller.ok_or("Missing storyboard view controller.")?;
            let (vc_class, _) = *objects
                .live
                .get(&vc_address)
                .ok_or("Storyboard view controller was deallocated during launch.")?;
            let memory =
                |address| guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data));
            let parent_lookup = |class| {
                guest_superclass(class, memory, &pointer_imports, &binding_libraries, &libraries)
            };
            for callback in root_view_lifecycle.by_ref() {
                if let Some((selector, method)) = inherited_guest_method(
                    vc_class,
                    callback,
                    &classes,
                    memory,
                    parent_lookup,
                )? {
                    registers[0] = vc_address;
                    registers[1] = selector;
                    registers[2] = 0; // Initial appearance is not animated by the simulator.
                    registers[30] = ROOT_VIEW_LIFECYCLE_RETURN;
                    pc = method;
                    break;
                }
            }
            if pc == ROOT_VIEW_LIFECYCLE_RETURN {
                pc = MAIN_EVENT_LOOP_RETURN;
            } else {
                continue;
            }
        }
        if pc == MAIN_EVENT_LOOP_RETURN {
            let rl = if let Some(rl) = threads[current_tid].run_loop {
                rl
            } else {
                let rl = foundation.alloc(SyntheticObjectKind::RunLoop, true)?;
                threads[current_tid].run_loop = Some(rl);
                sync.run_loops.insert(rl, RunLoopRecord::new());
                rl
            };
            let next_timer = next_run_loop_timer(&sync, &foundation, rl);
            let next_dl = next_display_link_tick(&foundation, rl);
            let rec = sync.run_loops.entry(rl).or_insert_with(RunLoopRecord::new);
            if rec.stopped {
                rec.stopped = false;
                return Ok(0);
            } else if let Some(idx) = dispatch_queue
                .iter()
                .position(|&(deadline, _)| deadline <= guest_time_ns)
            {
                let (_, block) = dispatch_queue.remove(idx);
                let invoke = guest_bytes_at(
                    block,
                    readable_regions(&text, &threads, &heap, &data),
                )
                .ok_or_else(|| "Unmapped dispatched guest block.".to_owned())
                .and_then(|bytes| u64_at(bytes, 16))?;
                dispatch_active.push(block);
                registers[0] = block;
                registers[30] = DISPATCH_BLOCK_RETURN;
                pc = invoke;
            } else if let Some((fire_date, timer)) = next_timer
                && fire_date <= guest_time_ns
            {
                let Some(SyntheticObjectKind::RunLoopTimer {
                    callout,
                    info,
                    target_selector,
                    deadline,
                    interval,
                    valid,
                }) = foundation
                    .objects
                    .get_mut(&timer)
                    .map(|object| &mut object.kind)
                else {
                    unreachable!();
                };
                if let Some(interval) = *interval {
                    let remainder = (guest_time_ns - fire_date) % interval;
                    *deadline = guest_time_ns.checked_add(interval - remainder);
                } else {
                    *valid = false;
                    *deadline = None;
                }
                if let Some((target, selector)) = *target_selector {
                    registers[0] = target;
                    registers[1] = selector;
                    registers[2] = timer;
                } else {
                    registers[0] = timer;
                    registers[1] = *info;
                }
                registers[30] = MAIN_EVENT_LOOP_RETURN;
                pc = *callout;
            } else if let Some(touch_event) = (rendered_frame_count >= 1)
                .then(|| {
                    interactive
                        .as_deref_mut()
                        .and_then(|io| io.pending_taps.pop_front())
                })
                .flatten()
                && let Some(vc_address) = root_view_controller
                && let Some(&(vc_class, _)) = objects.live.get(&vc_address)
            {
                last_touch_frame = rendered_frame_count;
                let (selector_name, phase, x, y): (&[u8], i64, f64, f64) = match touch_event {
                    TouchEvent::Began { x, y } => (b"touchesBegan:withEvent:", 0, x, y),
                    TouchEvent::Moved { x, y } => (b"touchesMoved:withEvent:", 1, x, y),
                    TouchEvent::Ended { x, y } => (b"touchesEnded:withEvent:", 3, x, y),
                    TouchEvent::Cancelled { x, y } => (b"touchesCancelled:withEvent:", 4, x, y),
                };
                if phase != 0 {
                    // Ensure a short ~1ms separation between touch down and up/move so
                    // we do not cross Dart's 500ms LongPressTooltipTimer threshold.
                    guest_time_ns = guest_time_ns.saturating_add(1_000_000);
                }
                let timestamp_s = guest_time_ns as f64 / 1_000_000_000.0;
                let touch_obj = if phase == 0 || active_touch.is_none() {
                    let obj = foundation.alloc(
                        SyntheticObjectKind::Touch {
                            x,
                            y,
                            phase,
                            timestamp_s,
                        },
                        false,
                    )?;
                    active_touch = Some(obj);
                    obj
                } else {
                    let obj = active_touch.unwrap();
                    if let Some(SyntheticObjectKind::Touch {
                        x: tx,
                        y: ty,
                        phase: tp,
                        timestamp_s: ts,
                    }) = foundation.objects.get_mut(&obj).map(|o| &mut o.kind)
                    {
                        *tx = x;
                        *ty = y;
                        *tp = phase;
                        *ts = timestamp_s;
                    }
                    if phase == 3 || phase == 4 {
                        active_touch = None;
                    }
                    obj
                };
                let touches_set = foundation.alloc(
                    SyntheticObjectKind::MutableSet {
                        items: vec![touch_obj],
                    },
                    false,
                )?;
                let event_obj =
                    foundation.alloc(SyntheticObjectKind::Event { timestamp_s }, false)?;
                let memory = |address| {
                    guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                };
                let mut found_method = None;
                let mut class = vc_class;
                for _ in 0..256 {
                    let Some(record) = classes.get(&class) else {
                        break;
                    };
                    if let Some(found) = guest_class_method(record, selector_name, memory)? {
                        found_method = Some(found);
                        break;
                    }
                    let slot = class
                        .checked_add(8)
                        .ok_or("Objective-C superclass address overflow.")?;
                    class = if let Some(symbol) = pointer_imports.get(&slot) {
                        let Some(parent) =
                            bound_export(slot, symbol, &binding_libraries, &libraries)?
                        else {
                            break;
                        };
                        parent
                    } else {
                        u64_at(
                            memory(slot).ok_or("Unmapped Objective-C superclass field.")?,
                            0,
                        )?
                    };
                }
                if let Some((selector, method)) = found_method {
                    if trace_flutter && trace_budget > 0 {
                        trace_budget -= 1;
                        eprintln!(
                            "[ycode-trace] TouchEvent phase={phase} x={x} y={y} touch={touch_obj:#x}"
                        );
                    }
                    registers[0] = vc_address;
                    registers[1] = selector;
                    registers[2] = touches_set;
                    registers[3] = event_obj;
                    registers[30] = MAIN_EVENT_LOOP_RETURN;
                    pc = method;
                }
            } else if let Some(responder) = (rendered_frame_count >= 1).then_some(first_responder).flatten()
                && let Some(&(resp_class, _)) = objects.live.get(&responder)
                && let Some(text_event) = interactive
                    .as_deref_mut()
                    .filter(|io| io.pending_taps.is_empty())
                    .and_then(|io| io.pending_text.pop_front())
            {
                let (selector_name, arg) = match text_event {
                    TextInputEvent::Insert(text) => (
                        b"insertText:".as_slice(),
                        Some(intern_nsstring(text.as_bytes(), &mut object_strings, &mut data)?),
                    ),
                    TextInputEvent::DeleteBackward => (b"deleteBackward".as_slice(), None),
                };
                let memory = |address| {
                    guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                };
                let mut found_method = None;
                let mut class = resp_class;
                for _ in 0..256 {
                    let Some(record) = classes.get(&class) else {
                        break;
                    };
                    if let Some(found) = guest_class_method(record, selector_name, memory)? {
                        found_method = Some(found);
                        break;
                    }
                    let slot = class
                        .checked_add(8)
                        .ok_or("Objective-C superclass address overflow.")?;
                    class = if let Some(symbol) = pointer_imports.get(&slot) {
                        let Some(parent) =
                            bound_export(slot, symbol, &binding_libraries, &libraries)?
                        else {
                            break;
                        };
                        parent
                    } else {
                        u64_at(
                            memory(slot).ok_or("Unmapped Objective-C superclass field.")?,
                            0,
                        )?
                    };
                }
                if let Some((selector, method)) = found_method {
                    if trace_flutter && trace_budget > 0 {
                        trace_budget -= 1;
                        eprintln!(
                            "[ycode-trace] TextInput responder={responder:#x} sel={}",
                            String::from_utf8_lossy(selector_name)
                        );
                    }
                    registers[0] = responder;
                    registers[1] = selector;
                    if let Some(arg) = arg {
                        registers[2] = arg;
                    }
                    registers[30] = MAIN_EVENT_LOOP_RETURN;
                    pc = method;
                }
            } else if let Some((tick_time, display)) = next_dl
                && (tick_time <= guest_time_ns || last_touch_frame >= 1)
            {
                guest_time_ns = guest_time_ns.max(tick_time);
                let Some(SyntheticObjectKind::DisplayLink {
                    target,
                    selector,
                    timestamp_ns,
                    ..
                }) = foundation
                    .objects
                    .get_mut(&display)
                    .map(|object| &mut object.kind)
                else {
                    unreachable!();
                };
                let (target, selector) = (*target, *selector);
                *timestamp_ns = guest_time_ns.max(1);
                if trace_flutter && trace_budget > 0 {
                    trace_budget -= 1;
                    eprintln!(
                        "[ycode-trace] DisplayLink tick target={target:#x} t={guest_time_ns}"
                    );
                }
                let dispatch = imports
                    .iter()
                    .find_map(|(&address, name)| (name == "_objc_msgSend").then_some(address))
                    .ok_or("CADisplayLink callback cannot find Objective-C dispatch.")?;
                registers[0] = target;
                registers[1] = selector;
                registers[2] = display;
                registers[30] = MAIN_EVENT_LOOP_RETURN;
                pc = dispatch;
            } else if rec.pending_wake {
                rec.pending_wake = false;
                yield_to_next_thread!();
            } else {
                threads[current_tid].state = ThreadState::BlockedOnRunLoop {
                    run_loop: rl,
                    return_pc: MAIN_EVENT_LOOP_RETURN,
                };
                yield_to_next_thread!();
            }
            continue;
        }
        }
        let import = if import_bloom.may_contain(pc) {
            imports.get(&pc).or_else(|| {
                pointer_imports
                    .get(&pc)
                    .filter(|name| is_callable_pointer(name))
            })
        } else {
            None
        };
        if let Some(name) = import {
            let mut swift_call = SwiftCall {
                name,
                x: &mut registers,
                v: &mut vectors,
                sp,
                tid: current_tid,
                host: &mut SwiftGuest {
                    text: &text,
                    threads: &mut threads,
                    heap: &mut heap,
                    data: &mut data,
                },
            };
            if let Some(next) = swift.call(&mut swift_call) {
                pc = next?;
                if pc == HOST_RETURN {
                    return Ok(registers[0]);
                }
                continue;
            }
            let guest_string = |address| {
                read_guest_string(address, readable_regions(&text, &threads, &heap, &data))
            };
            let parent_class = |class: u64| -> Result<Option<u64>, String> {
                let slot = class
                    .checked_add(8)
                    .ok_or("Objective-C superclass address overflow.")?;
                if let Some(symbol) = pointer_imports.get(&slot) {
                    return bound_export(slot, symbol, &binding_libraries, &libraries);
                }
                let bytes = guest_bytes_at(slot, readable_regions(&text, &threads, &heap, &data))
                    .ok_or("Unmapped Objective-C superclass field.")?;
                let value = u64_at(bytes, 0)?;
                Ok((value != 0).then_some(value))
            };
            registers[0] = match name.as_str() {
                "_setjmp" | "__setjmp" => {
                    let buffer = registers[0];
                    if jump_buffers.len() >= 4096
                        && !jump_buffers.contains_key(&(current_tid, buffer))
                    {
                        jump_buffers.retain(|&(tid, _), saved| {
                            let active_sp = if tid == current_tid {
                                sp
                            } else {
                                threads[tid].sp
                            };
                            saved.sp >= active_sp
                        });
                    }
                    if jump_buffers.len() >= 4096
                        && !jump_buffers.contains_key(&(current_tid, buffer))
                    {
                        return Err("Guest jump buffer budget exceeded.".into());
                    }
                    writable_slice(buffer, 8, &mut threads, &mut heap, &mut data)
                        .ok_or("Unwritable guest jump buffer.")?
                        .copy_from_slice(&buffer.to_le_bytes());
                    jump_buffers.insert(
                        (current_tid, buffer),
                        GuestJumpBuffer {
                            sp,
                            nonvolatile_registers: registers[19..31].try_into().unwrap(),
                            nonvolatile_vectors: std::array::from_fn(|i| {
                                vectors[8 + i][..8].try_into().unwrap()
                            }),
                            continuation_depths: [
                                cxx_frames.len(),
                                threads[current_tid].qsort_frames.len(),
                                array_callbacks.get(&current_tid).map_or(0, Vec::len),
                                block_helpers.get(&current_tid).map_or(0, Vec::len),
                            ],
                        },
                    );
                    0
                }
                "_longjmp" | "__longjmp" => {
                    let buffer = registers[0];
                    let saved = jump_buffers
                        .get(&(current_tid, buffer))
                        .ok_or("No matching setjmp call for this guest thread.")?;
                    let cookie =
                        guest_bytes_at(buffer, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok());
                    let [cxx, qsort, array, block] = saved.continuation_depths;
                    if sp > saved.sp
                        || cookie != Some(buffer)
                        || cxx > cxx_frames.len()
                        || qsort > threads[current_tid].qsort_frames.len()
                        || array > array_callbacks.get(&current_tid).map_or(0, Vec::len)
                        || block > block_helpers.get(&current_tid).map_or(0, Vec::len)
                    {
                        return Err("Guest longjmp references an inactive stack frame.".into());
                    }
                    cxx_frames.truncate(cxx);
                    threads[current_tid].qsort_frames.truncate(qsort);
                    if let Some(callbacks) = array_callbacks.get_mut(&current_tid) {
                        callbacks.truncate(array);
                    }
                    if let Some(helpers) = block_helpers.get_mut(&current_tid) {
                        helpers.truncate(block);
                    }
                    sp = saved.sp;
                    registers[19..31].copy_from_slice(&saved.nonvolatile_registers);
                    for (vector, low_bits) in
                        vectors[8..16].iter_mut().zip(saved.nonvolatile_vectors)
                    {
                        vector[..8].copy_from_slice(&low_bits);
                    }
                    registers[0] = match registers[1] as u32 {
                        0 => 1,
                        value => u64::from(value),
                    };
                    pc = registers[30];
                    continue;
                }
                "___isPlatformVersionAtLeast" => {
                    // Apple ABI: (uint32_t platform, uint32_t major, uint32_t minor, uint32_t subminor)
                    let major = registers[1] as i32;
                    let minor = registers[2] as i32;
                    let subminor = registers[3] as i32;
                    u64::from((18, 5, 0) >= (major, minor, subminor))
                }
                "_syslog" => {
                    if let Ok(fmt) = guest_string(registers[1]) {
                        let msg = format_c_printf(fmt, sp, |addr| {
                            guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                        });
                        last_log = String::from_utf8_lossy(&msg).into_owned();
                        if trace_flutter {
                            eprintln!("[guest-syslog] {}", last_log.trim());
                        }
                    }
                    0
                }
                "_abort" => {
                    return Err(if last_log.is_empty() {
                        format!("Guest called abort() from {:#x}.", registers[30])
                    } else {
                        format!(
                            "Guest called abort() from {:#x}: {}",
                            registers[30],
                            last_log.trim()
                        )
                    });
                }
                "_printf" | "_fprintf" => {
                    if trace_flutter {
                        let fmt_addr = if name == "_printf" {
                            registers[0]
                        } else {
                            registers[1]
                        };
                        if let Ok(fmt) = guest_string(fmt_addr) {
                            let msg = format_c_printf(fmt, sp, |addr| {
                                guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                            });
                            eprint!("[guest-{name}] {}", String::from_utf8_lossy(&msg));
                        }
                    }
                    0
                }
                "_vsyslog" | "_vfprintf" => {
                    if trace_flutter
                        && let Ok(fmt) = guest_string(registers[1])
                    {
                        let msg = format_c_printf(fmt, registers[2], |addr| {
                            guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                        });
                        eprintln!("[guest-{name}] {}", String::from_utf8_lossy(&msg).trim());
                    }
                    0
                }
                "_NSLog" => {
                    if trace_flutter
                        && let Ok(fmt) = read_nsstring(
                            registers[0],
                            &object_strings,
                            &pointer_imports,
                            |addr| {
                                guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                            },
                        )
                    {
                        eprintln!("[guest-NSLog] {}", String::from_utf8_lossy(&fmt));
                    }
                    0
                }
                "_puts" | "_fputs" => {
                    if trace_flutter
                        && let Ok(text_bytes) = guest_string(registers[0])
                    {
                        eprintln!("[guest-{name}] {}", String::from_utf8_lossy(text_bytes));
                    }
                    0
                }
                "_fflush" => 0,
                "_UIAccessibilityDarkerSystemColorsEnabled"
                | "_UIAccessibilityIsBoldTextEnabled"
                | "_UIAccessibilityIsInvertColorsEnabled"
                | "_UIAccessibilityIsOnOffSwitchLabelsEnabled"
                | "_UIAccessibilityIsReduceMotionEnabled"
                | "_UIAccessibilityIsVoiceOverRunning" => 0,
                "_os_log_create" => {
                    let subsystem = guest_string(registers[0])?.to_vec();
                    let category = guest_string(registers[1])?.to_vec();
                    let index = match logs.iter().position(|(saved_subsystem, saved_category)| {
                        saved_subsystem == &subsystem && saved_category == &category
                    }) {
                        Some(index) => index,
                        None if logs.len() < MAX_LOG_HANDLES => {
                            logs.push((subsystem, category));
                            logs.len() - 1
                        }
                        None => return Err("Guest logging handle limit exceeded.".into()),
                    };
                    LOG_HANDLE_BASE + index as u64 * 8
                }
                "_os_log_type_enabled" => {
                    let handle = registers[0].checked_sub(LOG_HANDLE_BASE).filter(|offset| {
                        offset.is_multiple_of(8) && offset / 8 < logs.len() as u64
                    });
                    if handle.is_none() {
                        return Err(format!("Invalid guest log handle {:#x}.", registers[0]));
                    }
                    // The compatibility runtime has no host log sink enabled.
                    0
                }
                "_bzero" | "_memset" => {
                    let address = registers[0];
                    let (fill, length) = if name == "_bzero" {
                        (0, registers[1])
                    } else {
                        (registers[1] as u8, registers[2])
                    };
                    let count = usize::try_from(length)
                        .ok()
                        .filter(|count| *count <= 1_048_576)
                        .ok_or("Guest memory fill exceeds the per-call memory budget.")?;
                    if count != 0 {
                        let end = address
                            .checked_add(length)
                            .ok_or("Guest memory fill address overflows.")?;
                        if pointer_imports
                            .range(address.saturating_sub(7)..end)
                            .next()
                            .is_some()
                        {
                            return Err(
                                "Guest memory fill intersects an indirect import slot.".into()
                            );
                        }
                        let target =
                            writable_slice(address, count, &mut threads, &mut heap, &mut data);
                        target
                            .ok_or_else(|| {
                                format!(
                                    "Guest memory fill writes outside writable memory at {address:#x}."
                                )
                            })?
                            .fill(fill);
                    }
                    if name == "_bzero" { 0 } else { address }
                }
                "_memcpy" | "_memmove" => {
                    let [destination, source, length] = [registers[0], registers[1], registers[2]];
                    if length == 0 {
                        destination
                    } else {
                        let count = usize::try_from(length)
                            .ok()
                            .filter(|count| *count <= 1_048_576)
                            .ok_or("Guest memory copy exceeds the per-call memory budget.")?;
                        let destination_end = destination
                            .checked_add(length)
                            .ok_or("Guest memory copy destination overflows.")?;
                        let source_end = source
                            .checked_add(length)
                            .ok_or("Guest memory copy source overflows.")?;
                        if name == "_memcpy" && destination < source_end && source < destination_end
                        {
                            return Err("Guest memcpy ranges overlap.".into());
                        }
                        for (start, end) in [(source, source_end), (destination, destination_end)] {
                            if pointer_imports
                                .range(start.saturating_sub(7)..end)
                                .next()
                                .is_some()
                            {
                                return Err(
                                    "Guest memory copy intersects an indirect import slot.".into(),
                                );
                            }
                        }
                        let regions = readable_regions(&text, &threads, &heap, &data);
                        let copied = guest_bytes_at(source, regions)
                            .and_then(|bytes| bytes.get(..count))
                            .ok_or_else(|| {
                                format!(
                                    "Guest memory copy reads outside mapped memory at {source:#x}."
                                )
                            })?
                            .to_vec();
                        let target =
                            writable_slice(destination, count, &mut threads, &mut heap, &mut data);
                        target
                            .ok_or_else(|| {
                                format!(
                                    "Guest memory copy writes outside writable memory at {destination:#x}."
                                )
                            })?
                            .copy_from_slice(&copied);
                        destination
                    }
                }
                "_dlsym" => {
                    let name = guest_string(registers[1])?;
                    let handle = registers[0] as i64;
                    let mut symbol = Vec::with_capacity(name.len() + 1);
                    symbol.push(b'_');
                    symbol.extend_from_slice(name);
                    let mut scopes = Vec::new();
                    match handle {
                        -2 | -5 => {
                            scopes.push((image.text_base, image.exports));
                            if handle == -2 {
                                scopes.extend(
                                    libraries
                                        .iter()
                                        .map(|lib| (lib.base, lib.exports.as_slice())),
                                );
                            }
                        }
                        _ => {
                            let library = libraries
                                .iter()
                                .find(|lib| lib.base == registers[0])
                                .ok_or_else(|| {
                                    format!("Unsupported dlsym guest handle {handle:#x}.")
                                })?;
                            scopes.push((library.base, library.exports.as_slice()));
                        }
                    }
                    let mut found = 0;
                    for (base, exports) in scopes {
                        if let Some(offset) = simulator_exports::lookup(exports, &symbol)? {
                            found = base
                                .checked_add(offset)
                                .ok_or("Mach-O export address overflow.")?;
                            if guest_bytes_at(
                                found,
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .is_none()
                            {
                                return Err(format!(
                                    "Mach-O export address {found:#x} is outside mapped memory."
                                ));
                            }
                            break;
                        }
                    }
                    found
                }
                "_dlopen" => {
                    if registers[0] == 0 {
                        // dlsym already recognizes the main image handle.
                        (-5_i64) as u64
                    } else {
                        let requested = std::str::from_utf8(guest_string(registers[0])?)
                            .map_err(|_| "Guest library path is not UTF-8.")?
                            .to_owned();
                        let executable =
                            executable.ok_or("Guest library lookup needs an executable path.")?;
                        let path = resolve_guest_library(executable, &image.rpaths, &requested)?;
                        let requested_path = path.clone();
                        let init_funcs = load_library_tree(
                            vec![path],
                            executable,
                            &image.rpaths,
                            &mut text,
                            &mut data,
                            &mut libraries,
                            &mut imports,
                            &mut pointer_imports,
                            &mut classes,
                            &mut synthetic_categories,
                            &mut binding_libraries,
                            &mut flutter_hooks,
                        )?;
                        let (new_call_bloom, new_ptr_bloom) =
                            PageBloom::rebuild_imports(&imports, &pointer_imports);
                        import_bloom = new_call_bloom;
                        pointer_import_bloom = new_ptr_bloom;
                        let lib_base = libraries
                            .iter()
                            .find(|lib| lib.path == requested_path)
                            .ok_or("Requested guest library was not mapped.")?
                            .base;
                        if !init_funcs.is_empty() {
                            let mut reversed: Vec<u64> = init_funcs.into_iter().rev().collect();
                            let first = reversed.pop().unwrap();
                            cxx_frames.push((lib_base, reversed, registers[30]));
                            registers[0] = 1;
                            registers[1] = GUEST_ARGV;
                            registers[2] = 0;
                            registers[3] = 0;
                            registers[30] = HOST_CONTINUATION_RETURN;
                            pc = first;
                            continue;
                        }
                        lib_base
                    }
                }
                "_$ss11CommandLineO10unsafeArgvSpySpys4Int8VGSgGvgZ" => GUEST_ARGV,
                "_$ss11CommandLineO4argcs5Int32VvgZ" => 1,
                "_NSStringFromClass" => {
                    if registers[0] == 0 {
                        0
                    } else {
                        let class = classes.get(&registers[0]).ok_or_else(|| {
                            format!(
                                "NSStringFromClass received an unknown class at {:#x}.",
                                registers[0]
                            )
                        })?;
                        let name = simulator_strings::display_class_name(&class.name);
                        intern_nsstring(&name, &mut object_strings, &mut data)?
                    }
                }
                "_objc_retainBlock" | "__Block_copy" | "__Block_object_assign"
                    if name != "__Block_object_assign" || registers[2] as u32 == 7 =>
                {
                    let destination = (name == "__Block_object_assign").then_some(registers[0]);
                    let block = if destination.is_some() {
                        registers[1]
                    } else {
                        registers[0]
                    };
                    let copy_address = if block == 0 {
                        0
                    } else if let Some(count) = block_references.get_mut(&block) {
                        *count = count
                            .checked_add(1)
                            .ok_or("Guest block reference count overflow.")?;
                        block
                    } else {
                        let memory = |address| {
                            guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                        };
                        let bytes = memory(block).ok_or("Unmapped guest block.")?;
                        let isa = if pointer_imports
                            .get(&block)
                            .is_some_and(|s| s == "__NSConcreteGlobalBlock")
                        {
                            synthetic_globals["__NSConcreteGlobalBlock"]
                        } else {
                            u64_at(bytes, 0)?
                        };
                        if isa == synthetic_globals["__NSConcreteGlobalBlock"] {
                            block
                        } else {
                            if isa != synthetic_globals["__NSConcreteStackBlock"] {
                                return Err(format!(
                                    "Unsupported guest block class {isa:#x} at {block:#x}."
                                ));
                            }
                            let flags = u32_at(bytes, 8)?;
                            let descriptor = memory(u64_at(bytes, 24)?)
                                .ok_or("Unmapped guest block descriptor.")?;
                            let helper = if flags & BLOCK_HAS_COPY_DISPOSE != 0 {
                                Some(u64_at(descriptor, 16)?)
                            } else {
                                None
                            };
                            let size = usize::try_from(u64_at(descriptor, 8)?)
                                .map_err(|_| "Guest block size overflow.")?;
                            let mut copy = bytes
                                .get(..size)
                                .filter(|bytes| bytes.len() >= 32)
                                .ok_or("Invalid guest block size.")?
                                .to_vec();
                            copy[..8].copy_from_slice(
                                &synthetic_globals["__NSConcreteMallocBlock"].to_le_bytes(),
                            );
                            copy[8..12].copy_from_slice(&(flags | BLOCK_NEEDS_FREE).to_le_bytes());
                            let address = heap.alloc(size, 16, false)?;
                            let offset = (address - heap.base()) as usize;
                            heap.bytes_mut()[offset..offset + size].copy_from_slice(&copy);
                            block_references.insert(address, 1);
                            if let Some(helper) = helper {
                                block_helpers.entry(current_tid).or_default().push((
                                    registers[30],
                                    BlockHelperResult::Copy {
                                        block: address,
                                        destination,
                                    },
                                ));
                                registers[0] = address;
                                registers[1] = block;
                                registers[30] = BLOCK_HELPER_RETURN;
                                pc = helper;
                                continue;
                            }
                            address
                        }
                    };
                    if let Some(destination) = destination {
                        store_block_capture(
                            destination,
                            copy_address,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )?;
                    }
                    copy_address
                }
                "__Block_object_assign"
                    if (registers[2] as u32) & 0x80 != 0 =>
                {
                    // BLOCK_BYREF_CALLER: ownership transfer without extra retain/copy.
                    store_block_capture(
                        registers[0],
                        registers[1],
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )?;
                    0
                }
                "__Block_object_dispose"
                    if (registers[1] as u32) & 0x80 != 0 =>
                {
                    // BLOCK_BYREF_CALLER: ARC emits explicit releases; MRC byrefs are unretained.
                    0
                }
                "__Block_object_assign"
                    if matches!((registers[2] as u32) & 0x6f, 8) =>
                {
                    // BLOCK_FIELD_IS_BYREF (__block variable promotion from stack to heap).
                    let destination = registers[0];
                    let src = registers[1];
                    let copy_address = if src == 0 {
                        0
                    } else {
                        let memory = |address| {
                            guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                        };
                        let bytes = memory(src).ok_or("Unmapped guest __block byref struct.")?;
                        let forwarding = u64_at(bytes, 8)?;
                        if let Some(count) = block_references.get_mut(&forwarding) {
                            *count = count
                                .checked_add(1)
                                .ok_or("Guest __block reference count overflow.")?;
                            forwarding
                        } else {
                            let byref_flags = u32_at(bytes, 16)?;
                            let size = usize::try_from(u32_at(bytes, 20)?)
                                .map_err(|_| "Guest __block size overflow.")?;
                            let helper = if byref_flags & BLOCK_HAS_COPY_DISPOSE != 0 {
                                Some(u64_at(bytes, 24)?)
                            } else {
                                None
                            };
                            let mut copy = bytes
                                .get(..size)
                                .filter(|b| b.len() >= 24)
                                .ok_or("Invalid guest __block size.")?
                                .to_vec();
                            let address = heap.alloc(size, 16, false)?;
                            copy[8..16].copy_from_slice(&address.to_le_bytes());
                            copy[16..20]
                                .copy_from_slice(&(byref_flags | BLOCK_NEEDS_FREE).to_le_bytes());
                            let offset = (address - heap.base()) as usize;
                            heap.bytes_mut()[offset..offset + size].copy_from_slice(&copy);
                            writable_slice(src + 8, 8, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest stack __block forwarding pointer.")?
                                .copy_from_slice(&address.to_le_bytes());
                            // Refcount 2: one for the stack owner, one for the heap block capture.
                            block_references.insert(address, 2);
                            if let Some(helper) = helper {
                                block_helpers.entry(current_tid).or_default().push((
                                    registers[30],
                                    BlockHelperResult::Copy {
                                        block: address,
                                        destination: Some(destination),
                                    },
                                ));
                                registers[0] = address;
                                registers[1] = src;
                                registers[30] = BLOCK_HELPER_RETURN;
                                pc = helper;
                                continue;
                            }
                            address
                        }
                    };
                    store_block_capture(
                        destination,
                        copy_address,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )?;
                    0
                }
                "__Block_object_dispose"
                    if matches!((registers[1] as u32) & 0x6f, 8) =>
                {
                    let src = registers[0];
                    if src != 0 {
                        let memory = |address| {
                            guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                        };
                        let bytes = memory(src).ok_or("Unmapped guest __block byref struct.")?;
                        let forwarding = u64_at(bytes, 8)?;
                        if let Some(count) = block_references.get_mut(&forwarding) {
                            *count -= 1;
                            if *count == 0 {
                                block_references.remove(&forwarding);
                                let fbytes = memory(forwarding)
                                    .ok_or("Unmapped guest heap __block byref struct.")?;
                                let byref_flags = u32_at(fbytes, 16)?;
                                if byref_flags & BLOCK_HAS_COPY_DISPOSE != 0 {
                                    let helper = u64_at(fbytes, 32)?;
                                    block_helpers.entry(current_tid).or_default().push((
                                        registers[30],
                                        BlockHelperResult::Dispose(forwarding),
                                    ));
                                    registers[0] = forwarding;
                                    registers[30] = BLOCK_HELPER_RETURN;
                                    pc = helper;
                                    continue;
                                }
                                heap.free(forwarding)?;
                            }
                        } else {
                            // Stack-only __block variable that was never promoted to the heap.
                            let byref_flags = u32_at(bytes, 16)?;
                            if byref_flags & BLOCK_HAS_COPY_DISPOSE != 0 {
                                let helper = u64_at(bytes, 32)?;
                                registers[0] = src;
                                pc = helper;
                                continue;
                            }
                        }
                    }
                    0
                }
                "__Block_object_assign" if (registers[2] as u32) & 0x7f != 3 => {
                    return Err(format!(
                        "Unsupported guest block capture flags {:#x}.",
                        registers[2] as u32
                    ));
                }
                "__Block_object_dispose" if !matches!((registers[1] as u32) & 0x7f, 3 | 7) => {
                    return Err(format!(
                        "Unsupported guest block dispose flags {:#x}.",
                        registers[1] as u32
                    ));
                }
                "_objc_retainAutoreleasedReturnValue"
                | "_objc_retain"
                | "_objc_release"
                | "__Block_release"
                | "__Block_object_assign"
                | "__Block_object_dispose"
                | "_objc_retainAutorelease"
                | "_objc_autoreleaseReturnValue"
                | "_objc_retainAutoreleaseReturnValue"
                | "_objc_unsafeClaimAutoreleasedReturnValue"
                | "_swift_unknownObjectRetain"
                | "_swift_unknownObjectRelease" => {
                    let destination = (name == "__Block_object_assign").then_some(registers[0]);
                    let value = if destination.is_some() {
                        registers[1]
                    } else {
                        registers[0]
                    };
                    let is_release = matches!(
                        name.as_str(),
                        "_objc_release"
                            | "_swift_unknownObjectRelease"
                            | "__Block_release"
                            | "__Block_object_dispose"
                    );
                    let is_retain = matches!(
                        name.as_str(),
                        "_objc_retain"
                            | "_objc_retainAutoreleasedReturnValue"
                            | "_objc_retainAutorelease"
                            | "_objc_retainAutoreleaseReturnValue"
                            | "_objc_unsafeClaimAutoreleasedReturnValue"
                            | "_swift_unknownObjectRetain"
                            | "__Block_object_assign"
                    );
                    if is_release
                        && (objects.live.contains_key(&value)
                            || foundation.objects.contains_key(&value))
                    {
                        release_managed_reference(
                            value,
                            &mut view_hierarchy,
                            &mut guest_views,
                            &mut objects,
                            &mut foundation,
                            &mut heap,
                        )?;
                    } else if let Some((_, count)) = objects.live.get_mut(&value) {
                        if is_retain {
                            *count = count
                                .checked_add(1)
                                .ok_or("Guest Objective-C reference count overflow.")?;
                        }
                    } else if foundation.objects.contains_key(&value) {
                        if is_retain {
                            foundation.retain(value);
                        }
                    } else if let Some(count) = block_references.get_mut(&value) {
                        if is_release {
                            *count -= 1;
                            if *count == 0 {
                                block_references.remove(&value);
                                let memory = |address| {
                                    guest_bytes_at(
                                        address,
                                        readable_regions(&text, &threads, &heap, &data),
                                    )
                                };
                                let bytes = memory(value).ok_or("Unmapped guest heap block.")?;
                                if u32_at(bytes, 8)? & BLOCK_HAS_COPY_DISPOSE != 0 {
                                    let descriptor = memory(u64_at(bytes, 24)?)
                                        .ok_or("Unmapped guest block descriptor.")?;
                                    let helper = u64_at(descriptor, 24)?;
                                    block_helpers
                                        .entry(current_tid)
                                        .or_default()
                                        .push((registers[30], BlockHelperResult::Dispose(value)));
                                    registers[0] = value;
                                    registers[30] = BLOCK_HELPER_RETURN;
                                    pc = helper;
                                    continue;
                                }
                                heap.free(value)?;
                            }
                        } else if is_retain {
                            *count = count
                                .checked_add(1)
                                .ok_or("Guest block reference count overflow.")?;
                        }
                    } else if value != 0
                        && !object_strings.contains_key(&value)
                        && !is_cfstring(value, &pointer_imports)
                        && !classes.contains_key(&value)
                        && SyntheticClass::from_address(value, GUEST_SYNTHETIC_CLASS_BASE).is_none()
                        && !pointer_imports
                            .get(&value)
                            .is_some_and(|s| s == "__NSConcreteGlobalBlock")
                        && !guest_bytes_at(value, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .is_some_and(|isa| {
                                isa == synthetic_globals["__NSConcreteStackBlock"]
                                    || isa == synthetic_globals["__NSConcreteGlobalBlock"]
                            })
                    {
                        return Err(format!(
                            "Unsupported Objective-C reference counting for object {value:#x}."
                        ));
                    }
                    if let Some(destination) = destination {
                        store_block_capture(
                            destination,
                            value,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )?;
                    }
                    value
                }
                "_swift_bridgeObjectRetain" | "_swift_bridgeObjectRelease" => {
                    let value = registers[0];
                    if value != 0 {
                        return Err(format!(
                            "Unsupported Swift bridge object reference counting for {value:#x}."
                        ));
                    }
                    0
                }
                "_objc_autoreleasePoolPush" => 1,
                "_objc_autoreleasePoolPop" => 0,
                "_objc_storeStrong" => {
                    let location = registers[0];
                    let new_value = registers[1];
                    let old_value =
                        guest_bytes_at(location, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .ok_or_else(|| {
                                format!("objc_storeStrong reads unmapped slot at {location:#x}.")
                            })?;
                    if new_value != 0 {
                        if let Some((_, count)) = objects.live.get_mut(&new_value) {
                            *count = count
                                .checked_add(1)
                                .ok_or("Guest Objective-C reference count overflow.")?;
                        } else {
                            foundation.retain(new_value);
                        }
                    }
                    writable_slice(location, 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!(
                                "objc_storeStrong writes outside writable memory at {location:#x}."
                            )
                        })?
                        .copy_from_slice(&new_value.to_le_bytes());
                    if old_value != 0 {
                        if let Some((_, count)) = objects.live.get_mut(&old_value) {
                            if *count > 1 {
                                *count -= 1;
                            }
                        } else {
                            release_foundation_object(old_value, &mut foundation, &mut heap)?;
                        }
                    }
                    0
                }
                "_objc_initWeak" | "_objc_storeWeak" => {
                    let location = registers[0];
                    let value = registers[1];
                    writable_slice(location, 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!("{name} writes outside writable memory at {location:#x}.")
                        })?
                        .copy_from_slice(&value.to_le_bytes());
                    value
                }
                "_objc_destroyWeak" => {
                    let location = registers[0];
                    writable_slice(location, 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!(
                                "objc_destroyWeak writes outside writable memory at {location:#x}."
                            )
                        })?
                        .copy_from_slice(&0_u64.to_le_bytes());
                    0
                }
                "_objc_loadWeakRetained" => {
                    let location = registers[0];
                    let value =
                        guest_bytes_at(location, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .ok_or_else(|| {
                                format!(
                                    "objc_loadWeakRetained reads unmapped slot at {location:#x}."
                                )
                            })?;
                    if value != 0 {
                        if let Some((_, count)) = objects.live.get_mut(&value) {
                            *count = count.saturating_add(1);
                        } else {
                            foundation.retain(value);
                        }
                    }
                    value
                }
                "_objc_copyWeak" | "_objc_moveWeak" => {
                    let dst = registers[0];
                    let src = registers[1];
                    let value =
                        guest_bytes_at(src, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .ok_or_else(|| format!("{name} reads unmapped slot at {src:#x}."))?;
                    writable_slice(dst, 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!("{name} writes outside writable memory at {dst:#x}.")
                        })?
                        .copy_from_slice(&value.to_le_bytes());
                    if name == "_objc_moveWeak" {
                        writable_slice(src, 8, &mut threads, &mut heap, &mut data)
                            .ok_or_else(|| {
                                format!("{name} clears outside writable memory at {src:#x}.")
                            })?
                            .copy_from_slice(&0_u64.to_le_bytes());
                    }
                    0
                }
                "_objc_getProperty" => {
                    let slot = registers[0].wrapping_add(registers[2]);
                    let value =
                        guest_bytes_at(slot, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .ok_or_else(|| {
                                format!("objc_getProperty reads unmapped slot at {slot:#x}.")
                            })?;
                    if value != 0 {
                        if let Some((_, count)) = objects.live.get_mut(&value) {
                            *count = count.saturating_add(1);
                        } else {
                            foundation.retain(value);
                        }
                    }
                    value
                }
                "_objc_setProperty_nonatomic_copy"
                | "_objc_setProperty_atomic"
                | "_objc_setProperty_atomic_copy" => {
                    let slot = registers[0].wrapping_add(registers[3]);
                    let new_value = registers[2];
                    let old_value =
                        guest_bytes_at(slot, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .ok_or_else(|| format!("{name} reads unmapped slot at {slot:#x}."))?;
                    if new_value != 0 {
                        if let Some((_, count)) = objects.live.get_mut(&new_value) {
                            *count = count.saturating_add(1);
                        } else {
                            foundation.retain(new_value);
                        }
                    }
                    writable_slice(slot, 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!("{name} writes outside writable memory at {slot:#x}.")
                        })?
                        .copy_from_slice(&new_value.to_le_bytes());
                    if old_value != 0 {
                        if let Some((_, count)) = objects.live.get_mut(&old_value) {
                            if *count > 1 {
                                *count -= 1;
                            }
                        } else {
                            release_foundation_object(old_value, &mut foundation, &mut heap)?;
                        }
                    }
                    0
                }
                "_objc_alloc" | "_objc_allocWithZone" => {
                    let class = registers[0];
                    if let Some(synth) =
                        SyntheticClass::from_address(class, GUEST_SYNTHETIC_CLASS_BASE)
                    {
                        match synth {
                            SyntheticClass::NsMutableDictionary => foundation.alloc(
                                SyntheticObjectKind::MutableDictionary {
                                    entries: BTreeMap::new(),
                                },
                                false,
                            )?,
                            SyntheticClass::NsMutableArray | SyntheticClass::NsArray => foundation
                                .alloc(SyntheticObjectKind::Array { items: Vec::new() }, false)?,
                            SyntheticClass::NsMutableSet => foundation.alloc(
                                SyntheticObjectKind::MutableSet { items: Vec::new() },
                                false,
                            )?,
                            SyntheticClass::NsObject => {
                                foundation.alloc(SyntheticObjectKind::PlainObject, false)?
                            }
                            SyntheticClass::CaLayer => {
                                foundation.alloc(SyntheticObjectKind::Layer, false)?
                            }
                            SyntheticClass::UiView | SyntheticClass::UiScrollView => foundation
                                .alloc_view([0; 4], synth == SyntheticClass::UiScrollView)?,
                            SyntheticClass::NsDictionary => foundation.alloc(
                                SyntheticObjectKind::Dictionary {
                                    entries: plist::Dictionary::new(),
                                },
                                false,
                            )?,
                            SyntheticClass::NsLocale => foundation.alloc(
                                SyntheticObjectKind::Locale {
                                    identifier: DEFAULT_LOCALE.to_vec(),
                                },
                                false,
                            )?,
                            SyntheticClass::UiGestureRecognizer => {
                                foundation.alloc(SyntheticObjectKind::GestureRecognizer, false)?
                            }
                            SyntheticClass::NsOperationQueue => {
                                foundation.alloc(SyntheticObjectKind::OperationQueue, false)?
                            }
                            SyntheticClass::NsData => {
                                allocate_foundation_data(&[], &mut foundation, &mut heap)?
                            }
                            SyntheticClass::NsString => {
                                intern_nsstring(b"", &mut object_strings, &mut data)?
                            }
                            SyntheticClass::NsMutableString => {
                                allocate_nsstring(b"", true, &mut object_strings, &mut data)?
                            }
                            SyntheticClass::NsUrl => {
                                foundation.alloc(
                                    SyntheticObjectKind::Url { path: Vec::new() },
                                    false,
                                )?
                            }
                            SyntheticClass::NsNetService => {
                                foundation.alloc(SyntheticObjectKind::PlainObject, false)?
                            }
                            _ => {
                                return Err(format!(
                                    "Unsupported _objc_alloc on synthetic class {synth:?}."
                                ));
                            }
                        }
                    } else {
                        let memory = |address| {
                            guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                        };
                        let mut ctors = Vec::new();
                        let mut cur = class;
                        for _ in 0..256 {
                            let Some(rec) = classes.get(&cur) else {
                                break;
                            };
                            if let Some((_, addr)) =
                                guest_class_method(rec, b".cxx_construct", memory)?
                            {
                                ctors.push(addr);
                            }
                            let Some(next) = parent_class(cur)? else {
                                break;
                            };
                            cur = next;
                        }
                        let allocation = objects.allocate(class, &classes, memory, parent_class)?;
                        let address = allocation.address;
                        data.push(allocation);
                        if let Some(first_ctor) = ctors.pop() {
                            cxx_frames.push((address, ctors, registers[30]));
                            registers[0] = address;
                            registers[30] = HOST_CONTINUATION_RETURN;
                            pc = first_ctor;
                            continue;
                        }
                        address
                    }
                }
                "_objc_msgSend" => {
                    let receiver = registers[0];
                    if receiver == 0 {
                        0
                    } else {
                        let selector = guest_string(registers[1])?.to_vec();
                        if let Some(synth_class) =
                            SyntheticClass::from_address(receiver, GUEST_SYNTHETIC_CLASS_BASE)
                        {
                            match (synth_class, selector.as_slice()) {
                                (
                                    SyntheticClass::CaDisplayLink,
                                    b"displayLinkWithTarget:selector:",
                                ) => {
                                    guest_string(registers[3])?;
                                    foundation.alloc(
                                        SyntheticObjectKind::DisplayLink {
                                            target: registers[2],
                                            selector: registers[3],
                                            run_loop: None,
                                            paused: false,
                                            invalidated: false,
                                            preferred_fps: SCREEN_FPS,
                                            timestamp_ns: 0,
                                        },
                                        false,
                                    )?
                                }
                                (SyntheticClass::NsRunLoop, b"mainRunLoop" | b"currentRunLoop") => {
                                    let tid = if selector == b"mainRunLoop" {
                                        0
                                    } else {
                                        current_tid
                                    };
                                    if let Some(rl) = threads[tid].run_loop {
                                        rl
                                    } else {
                                        let rl =
                                            foundation.alloc(SyntheticObjectKind::RunLoop, true)?;
                                        threads[tid].run_loop = Some(rl);
                                        sync.run_loops.insert(rl, RunLoopRecord::new());
                                        rl
                                    }
                                }
                                (_, b"class") => receiver,
                                (SyntheticClass::NsString, b"stringWithUTF8String:") => {
                                    let utf8 = guest_string(registers[2])?.to_vec();
                                    intern_nsstring(&utf8, &mut object_strings, &mut data)?
                                }
                                (SyntheticClass::NsString, b"stringWithFormat:") => {
                                    let fmt = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    // ARM64 Darwin ABI passes variadic arguments on the stack at [sp + i*8].
                                    let mut out = Vec::new();
                                    let mut i = 0;
                                    let mut arg_index = 0_u64;
                                    while i < fmt.len() {
                                        if fmt[i] != b'%' {
                                            out.push(fmt[i]);
                                            i += 1;
                                            continue;
                                        }
                                        i += 1;
                                        if i < fmt.len() && fmt[i] == b'%' {
                                            out.push(b'%');
                                            i += 1;
                                            continue;
                                        }
                                        // Skip flags, width, precision, and length modifiers.
                                        while i < fmt.len()
                                            && matches!(
                                                fmt[i],
                                                b'-' | b'+' | b' ' | b'#' | b'0'
                                                    ..=b'9' | b'.' | b'l' | b'z' | b'h'
                                            )
                                        {
                                            i += 1;
                                        }
                                        let spec = fmt.get(i).copied().unwrap_or(0);
                                        i += 1;
                                        let raw_arg = guest_bytes_at(
                                            sp + arg_index * 8,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .and_then(|bytes| u64_at(bytes, 0).ok())
                                        .unwrap_or(0);
                                        arg_index += 1;
                                        match spec {
                                            b'@' => {
                                                if raw_arg == 0 {
                                                    out.extend_from_slice(b"(null)");
                                                } else if let Ok(s) = read_nsstring(
                                                    raw_arg,
                                                    &object_strings,
                                                    &pointer_imports,
                                                    |addr| {
                                                        guest_bytes_at(
                                                            addr,
                                                            readable_regions(
                                                                &text, &threads, &heap, &data,
                                                            ),
                                                        )
                                                    },
                                                ) {
                                                    out.extend_from_slice(&s);
                                                } else {
                                                    out.extend_from_slice(
                                                        format!("<object {raw_arg:#x}>").as_bytes(),
                                                    );
                                                }
                                            }
                                            b's' => {
                                                if raw_arg != 0
                                                    && let Ok(s) = guest_string(raw_arg)
                                                {
                                                    out.extend_from_slice(s);
                                                }
                                            }
                                            b'd' | b'i' => {
                                                out.extend_from_slice(
                                                    (raw_arg as i64).to_string().as_bytes(),
                                                );
                                            }
                                            b'u' => {
                                                out.extend_from_slice(
                                                    raw_arg.to_string().as_bytes(),
                                                );
                                            }
                                            b'x' | b'X' | b'p' => {
                                                out.extend_from_slice(
                                                    format!("{raw_arg:x}").as_bytes(),
                                                );
                                            }
                                            _ => {}
                                        }
                                    }
                                    intern_nsstring(&out, &mut object_strings, &mut data)?
                                }
                                (SyntheticClass::NsFileManager, b"defaultManager") => foundation
                                    .singleton(
                                        |s| &mut s.file_manager,
                                        SyntheticObjectKind::FileManager,
                                    )?,
                                (SyntheticClass::NsUrl, b"fileURLWithPath:")
                                | (SyntheticClass::NsUrl, b"URLWithString:") => {
                                    let path = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    foundation.alloc(SyntheticObjectKind::Url { path }, false)?
                                }
                                (SyntheticClass::NsUrl, b"URLWithString:relativeToURL:") => {
                                    let rel = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let rel_str = String::from_utf8_lossy(&rel);
                                    let joined = if let Some(SyntheticObjectKind::Url { path }) =
                                        foundation.objects.get(&registers[3]).map(|o| &o.kind)
                                    {
                                        simulator_darwin::join_guest_posix_path(
                                            String::from_utf8_lossy(path).as_ref(),
                                            rel_str.as_ref(),
                                        )
                                        .into_bytes()
                                    } else {
                                        rel
                                    };
                                    foundation
                                        .alloc(SyntheticObjectKind::Url { path: joined }, false)?
                                }
                                (SyntheticClass::NsNumber, b"numberWithBool:") => foundation
                                    .alloc(
                                        SyntheticObjectKind::NumberBool(registers[2] != 0),
                                        false,
                                    )?,
                                (
                                    SyntheticClass::NsNumber,
                                    b"numberWithInt:"
                                    | b"numberWithInteger:"
                                    | b"numberWithLong:"
                                    | b"numberWithLongLong:"
                                    | b"numberWithUnsignedInt:"
                                    | b"numberWithUnsignedInteger:"
                                    | b"numberWithUnsignedLong:"
                                    | b"numberWithUnsignedLongLong:"
                                    | b"numberWithShort:"
                                    | b"numberWithChar:",
                                ) => foundation.alloc(
                                    SyntheticObjectKind::NumberInt(registers[2] as i64),
                                    false,
                                )?,
                                (
                                    SyntheticClass::NsNumber,
                                    b"numberWithDouble:" | b"numberWithFloat:",
                                ) => {
                                    let val = if selector.as_slice() == b"numberWithFloat:" {
                                        f64::from(f32::from_le_bytes(
                                            vectors[0][..4].try_into().unwrap(),
                                        ))
                                    } else {
                                        f64::from_le_bytes(vectors[0][..8].try_into().unwrap())
                                    };
                                    foundation
                                        .alloc(SyntheticObjectKind::NumberFloat(val), false)?
                                }
                                (SyntheticClass::NsBundle, b"mainBundle") => {
                                    let dir = app_bundle_dir.clone();
                                    let info = info_plist.clone();
                                    foundation.singleton(
                                        |s| &mut s.main_bundle,
                                        SyntheticObjectKind::Bundle { dir, info },
                                    )?
                                }
                                (SyntheticClass::NsBundle, b"bundleForClass:") => {
                                    let dir = classes
                                        .get(&registers[2])
                                        .and_then(|c| c.bundle_dir.clone())
                                        .or_else(|| app_bundle_dir.clone());
                                    let info =
                                        dir.as_deref().and_then(simulator_darwin::load_bundle_info);
                                    foundation
                                        .alloc(SyntheticObjectKind::Bundle { dir, info }, false)?
                                }
                                (SyntheticClass::NsBundle, b"bundleWithPath:") => {
                                    if registers[2] == 0 {
                                        0
                                    } else {
                                        let raw = read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?;
                                        let raw_str = String::from_utf8_lossy(&raw);
                                        if let Some(root) = &app_bundle_dir
                                            && let Ok(canon) = fs::canonicalize(
                                                simulator_darwin::resolve_guest_bundle_path(
                                                    root,
                                                    root,
                                                    raw_str.as_ref(),
                                                ),
                                            )
                                            && canon.starts_with(root)
                                            && canon.is_dir()
                                        {
                                            let info = simulator_darwin::load_bundle_info(&canon);
                                            foundation.alloc(
                                                SyntheticObjectKind::Bundle {
                                                    dir: Some(canon),
                                                    info,
                                                },
                                                false,
                                            )?
                                        } else {
                                            0
                                        }
                                    }
                                }
                                (SyntheticClass::NsBundle, b"bundleWithURL:") => {
                                    let path_bytes = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Url { path }) => {
                                            Some(path.clone())
                                        }
                                        _ => None,
                                    };
                                    if let Some(raw) = path_bytes {
                                        let raw_str = String::from_utf8_lossy(&raw);
                                        if let Some(root) = &app_bundle_dir
                                            && let Ok(canon) = fs::canonicalize(
                                                simulator_darwin::resolve_guest_bundle_path(
                                                    root,
                                                    root,
                                                    raw_str.as_ref(),
                                                ),
                                            )
                                            && canon.starts_with(root)
                                            && canon.is_dir()
                                        {
                                            let info = simulator_darwin::load_bundle_info(&canon);
                                            foundation.alloc(
                                                SyntheticObjectKind::Bundle {
                                                    dir: Some(canon),
                                                    info,
                                                },
                                                false,
                                            )?
                                        } else {
                                            0
                                        }
                                    } else {
                                        0
                                    }
                                }
                                (SyntheticClass::NsBundle, b"bundleWithIdentifier:") => {
                                    if registers[2] == 0 {
                                        0
                                    } else {
                                        let target_id = read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?;
                                        let target_str = String::from_utf8_lossy(&target_id);
                                        let mut matched = None;
                                        if let Some(root) = &app_bundle_dir {
                                            let mut dirs = vec![root.clone()];
                                            if let Ok(entries) =
                                                fs::read_dir(root.join("Frameworks"))
                                            {
                                                for entry in entries.flatten() {
                                                    if entry.path().is_dir() {
                                                        dirs.push(entry.path());
                                                    }
                                                }
                                            }
                                            for dir in dirs {
                                                if let Some(info) =
                                                    simulator_darwin::load_bundle_info(&dir)
                                                    && info
                                                        .get("CFBundleIdentifier")
                                                        .and_then(plist::Value::as_string)
                                                        == Some(target_str.as_ref())
                                                {
                                                    matched = Some((dir, info));
                                                    break;
                                                }
                                            }
                                        }
                                        if let Some((dir, info)) = matched {
                                            foundation.alloc(
                                                SyntheticObjectKind::Bundle {
                                                    dir: Some(dir),
                                                    info: Some(info),
                                                },
                                                false,
                                            )?
                                        } else {
                                            0
                                        }
                                    }
                                }
                                (SyntheticClass::NsProcessInfo, b"processInfo") => foundation
                                    .singleton(
                                        |s| &mut s.process_info,
                                        SyntheticObjectKind::ProcessInfo,
                                    )?,
                                (SyntheticClass::UiScreen, b"mainScreen") => foundation.singleton(
                                    |s| &mut s.main_screen,
                                    SyntheticObjectKind::Screen,
                                )?,
                                (
                                    SyntheticClass::NsLocale,
                                    b"currentLocale" | b"autoupdatingCurrentLocale",
                                ) => foundation.singleton(
                                    |s| &mut s.current_locale,
                                    SyntheticObjectKind::Locale {
                                        identifier: DEFAULT_LOCALE.to_vec(),
                                    },
                                )?,
                                (SyntheticClass::NsLocale, b"preferredLanguages") => {
                                    let language = intern_nsstring(
                                        DEFAULT_LANGUAGE,
                                        &mut object_strings,
                                        &mut data,
                                    )?;
                                    foundation.alloc(
                                        SyntheticObjectKind::Array {
                                            items: vec![language],
                                        },
                                        false,
                                    )?
                                }
                                (SyntheticClass::NsLocale, b"localeWithLocaleIdentifier:") => {
                                    let memory = |address| {
                                        guest_bytes_at(
                                            address,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                    };
                                    let identifier = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        memory,
                                    )?;
                                    foundation
                                        .alloc(SyntheticObjectKind::Locale { identifier }, false)?
                                }
                                (
                                    SyntheticClass::UiColor,
                                    b"whiteColor" | b"systemBackgroundColor",
                                ) => foundation.singleton(
                                    |s| &mut s.white_color,
                                    SyntheticObjectKind::Color,
                                )?,
                                (SyntheticClass::NsNull, b"null") => foundation
                                    .singleton(|s| &mut s.null, SyntheticObjectKind::Null)?,
                                (
                                    SyntheticClass::NsJsonSerialization,
                                    b"dataWithJSONObject:options:error:",
                                ) => {
                                    let memory = |address| {
                                        guest_bytes_at(
                                            address,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                    };
                                    let bytes = simulator_json::encode(
                                        &foundation,
                                        registers[2],
                                        registers[3],
                                        |address| {
                                            read_nsstring(
                                                address,
                                                &object_strings,
                                                &pointer_imports,
                                                memory,
                                            )
                                        },
                                    )?;
                                    if registers[4] != 0
                                        && let Some(slot) = writable_slice(
                                            registers[4],
                                            8,
                                            &mut threads,
                                            &mut heap,
                                            &mut data,
                                        )
                                    {
                                        slot.copy_from_slice(&0_u64.to_le_bytes());
                                    }
                                    allocate_foundation_data(&bytes, &mut foundation, &mut heap)?
                                }
                                (
                                    SyntheticClass::NsJsonSerialization,
                                    b"JSONObjectWithData:options:error:",
                                ) => {
                                    let data_obj = registers[2];
                                    let options = registers[3];
                                    let err_out = registers[4];
                                    if err_out != 0
                                        && let Some(slot) = writable_slice(
                                            err_out,
                                            8,
                                            &mut threads,
                                            &mut heap,
                                            &mut data,
                                        )
                                    {
                                        slot.copy_from_slice(&0_u64.to_le_bytes());
                                    }
                                    let bytes = match foundation
                                        .objects
                                        .get(&data_obj)
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Data { address, length }) => {
                                            let off = (*address - heap.base()) as usize;
                                            heap.bytes()[off..off + *length].to_vec()
                                        }
                                        _ => {
                                            return Err(
                                                "JSONObjectWithData: received non-NSData input."
                                                    .into(),
                                            );
                                        }
                                    };
                                    simulator_json::decode(
                                        &mut foundation,
                                        &bytes,
                                        options,
                                        |s| intern_nsstring(s, &mut object_strings, &mut data),
                                    )?
                                }
                                (SyntheticClass::NsJsonSerialization, b"isValidJSONObject:") => {
                                    u64::from(matches!(
                                        foundation.objects.get(&registers[2]).map(|o| &o.kind),
                                        Some(
                                            SyntheticObjectKind::Array { .. }
                                                | SyntheticObjectKind::Dictionary { .. }
                                                | SyntheticObjectKind::MutableDictionary { .. }
                                        )
                                    ))
                                }
                                (SyntheticClass::NsAssertionHandler, b"currentHandler") => {
                                    foundation.alloc(SyntheticObjectKind::AssertionHandler, true)?
                                }
                                (
                                    SyntheticClass::NsDictionary
                                    | SyntheticClass::NsMutableDictionary,
                                    b"dictionaryWithObjects:forKeys:count:",
                                ) => {
                                    let objs_ptr = registers[2];
                                    let keys_ptr = registers[3];
                                    let count =
                                        usize::try_from(registers[4]).unwrap_or(0).min(4096);
                                    let mut entries = BTreeMap::new();
                                    for i in 0..count {
                                        let obj = guest_bytes_at(
                                            objs_ptr + (i * 8) as u64,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .and_then(|b| u64_at(b, 0).ok())
                                        .unwrap_or(0);
                                        let key_ptr = guest_bytes_at(
                                            keys_ptr + (i * 8) as u64,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .and_then(|b| u64_at(b, 0).ok())
                                        .unwrap_or(0);
                                        let key_bytes = dict_key_bytes(
                                            key_ptr,
                                            &object_strings,
                                            &pointer_imports,
                                            &foundation,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        );
                                        entries.insert(key_bytes, obj);
                                    }
                                    foundation.alloc(
                                        SyntheticObjectKind::MutableDictionary { entries },
                                        false,
                                    )?
                                }
                                (
                                    SyntheticClass::NsArray | SyntheticClass::NsMutableArray,
                                    b"arrayWithObjects:count:",
                                ) => {
                                    let objs_ptr = registers[2];
                                    let count =
                                        usize::try_from(registers[3]).unwrap_or(0).min(4096);
                                    let mut items = Vec::with_capacity(count);
                                    for i in 0..count {
                                        let obj = guest_bytes_at(
                                            objs_ptr + (i * 8) as u64,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .and_then(|b| u64_at(b, 0).ok())
                                        .unwrap_or(0);
                                        items.push(obj);
                                    }
                                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                                }
                                (
                                    SyntheticClass::NsMutableDictionary
                                    | SyntheticClass::NsDictionary,
                                    b"dictionary" | b"dictionaryWithCapacity:",
                                ) => foundation
                                    .alloc(
                                        SyntheticObjectKind::MutableDictionary {
                                            entries: BTreeMap::new(),
                                        },
                                        false,
                                    )?,
                                (
                                    SyntheticClass::NsMutableDictionary
                                    | SyntheticClass::NsDictionary,
                                    b"dictionaryWithDictionary:",
                                ) => {
                                    let entries = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::MutableDictionary {
                                            entries,
                                        }) => entries.clone(),
                                        _ => BTreeMap::new(),
                                    };
                                    foundation.alloc(
                                        SyntheticObjectKind::MutableDictionary { entries },
                                        false,
                                    )?
                                }
                                (
                                    SyntheticClass::NsMutableDictionary
                                    | SyntheticClass::NsDictionary,
                                    b"dictionaryWithObject:forKey:",
                                ) => {
                                    let mut entries = BTreeMap::new();
                                    let key = dict_key_bytes(
                                        registers[3],
                                        &object_strings,
                                        &pointer_imports,
                                        &foundation,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    );
                                    entries.insert(key, registers[2]);
                                    foundation.alloc(
                                        SyntheticObjectKind::MutableDictionary { entries },
                                        false,
                                    )?
                                }
                                (
                                    SyntheticClass::NsArray | SyntheticClass::NsMutableArray,
                                    b"array" | b"arrayWithCapacity:",
                                ) => foundation.alloc(
                                    SyntheticObjectKind::Array { items: Vec::new() },
                                    false,
                                )?,
                                (
                                    SyntheticClass::NsArray | SyntheticClass::NsMutableArray,
                                    b"arrayWithObject:",
                                ) => foundation.alloc(
                                    SyntheticObjectKind::Array {
                                        items: if registers[2] != 0 {
                                            vec![registers[2]]
                                        } else {
                                            Vec::new()
                                        },
                                    },
                                    false,
                                )?,
                                (
                                    SyntheticClass::NsArray | SyntheticClass::NsMutableArray,
                                    b"arrayWithArray:",
                                ) => {
                                    let items = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Array { items }) => items.clone(),
                                        _ => Vec::new(),
                                    };
                                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                                }
                                (
                                    SyntheticClass::NsMutableSet,
                                    b"set" | b"setWithCapacity:",
                                ) => foundation.alloc(
                                    SyntheticObjectKind::MutableSet { items: Vec::new() },
                                    false,
                                )?,
                                (SyntheticClass::NsMutableSet, b"setWithObject:") => {
                                    foundation.alloc(
                                        SyntheticObjectKind::MutableSet {
                                            items: if registers[2] != 0 {
                                                vec![registers[2]]
                                            } else {
                                                Vec::new()
                                            },
                                        },
                                        false,
                                    )?
                                }
                                (SyntheticClass::NsMutableSet, b"setWithArray:") => {
                                    let items = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Array { items }) => items.clone(),
                                        _ => Vec::new(),
                                    };
                                    foundation
                                        .alloc(SyntheticObjectKind::MutableSet { items }, false)?
                                }
                                (
                                    SyntheticClass::NsString,
                                    b"string" | b"stringWithCapacity:",
                                ) => intern_nsstring(b"", &mut object_strings, &mut data)?,
                                (SyntheticClass::NsString, b"stringWithString:") => {
                                    let bytes = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| guest_bytes_at(
                                            addr, readable_regions(&text, &threads, &heap, &data),
                                        ),
                                    )?;
                                    intern_nsstring(&bytes, &mut object_strings, &mut data)?
                                }
                                (SyntheticClass::NsData, b"dataWithLength:") => {
                                    let len = usize::try_from(registers[2])
                                        .unwrap_or(0)
                                        .min(32 * 1024 * 1024);
                                    allocate_foundation_data(
                                        &vec![0_u8; len],
                                        &mut foundation,
                                        &mut heap,
                                    )?
                                }
                                (SyntheticClass::NsNumber, b"valueWithCGRect:") => foundation
                                    .alloc(SyntheticObjectKind::NumberInt(0), false)?,
                                (SyntheticClass::UiStoryboard, b"storyboardWithName:bundle:") => {
                                    let memory = |address| {
                                        guest_bytes_at(
                                            address,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                    };
                                    let name = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        memory,
                                    )?;
                                    let name = std::str::from_utf8(&name)
                                        .map_err(|_| "Invalid storyboard resource name.")?;
                                    let bundle = if registers[3] == 0 {
                                        app_bundle_dir.as_deref()
                                    } else {
                                        let Some(SyntheticObjectKind::Bundle { dir, .. }) =
                                            foundation
                                                .objects
                                                .get(&registers[3])
                                                .map(|object| &object.kind)
                                        else {
                                            return Err(
                                                "UIStoryboard requires a guest bundle.".into()
                                            );
                                        };
                                        dir.as_deref()
                                    }
                                    .ok_or("UIStoryboard could not find a bundle directory.")?;
                                    let root_class =
                                        simulator_nib::storyboard_controller_class(bundle, name)?
                                            .ok_or_else(|| {
                                            format!(
                                                "Storyboard {name} has no root view controller."
                                            )
                                        })?;
                                    foundation.alloc(
                                        SyntheticObjectKind::Storyboard { root_class },
                                        false,
                                    )?
                                }
                                (SyntheticClass::NsThread, b"currentThread") => foundation.alloc(
                                    SyntheticObjectKind::Thread { tid: current_tid },
                                    false,
                                )?,
                                (SyntheticClass::NsThread, b"mainThread") => foundation
                                    .alloc(SyntheticObjectKind::Thread { tid: 0 }, false)?,
                                (SyntheticClass::NsThread, b"isMainThread") => {
                                    u64::from(current_tid == 0)
                                }
                                (SyntheticClass::NsThread, b"setThreadPriority:") => 1,
                                (SyntheticClass::NsNotificationCenter, b"defaultCenter") => {
                                    foundation.singleton(
                                        |s| &mut s.notification_center,
                                        SyntheticObjectKind::NotificationCenter,
                                    )?
                                }
                                (SyntheticClass::NsPointerArray, b"weakObjectsPointerArray") => {
                                    foundation.alloc(
                                        SyntheticObjectKind::PointerArray { items: Vec::new() },
                                        false,
                                    )?
                                }
                                (SyntheticClass::UiApplication, b"sharedApplication") => foundation
                                    .singleton(
                                        |s| &mut s.shared_application,
                                        SyntheticObjectKind::Application,
                                    )?,
                                (
                                    SyntheticClass::NsOperationQueue,
                                    b"mainQueue" | b"currentQueue",
                                ) => foundation.singleton(
                                    |s| &mut s.main_operation_queue,
                                    SyntheticObjectKind::OperationQueue,
                                )?,
                                (SyntheticClass::UiDevice, b"currentDevice") => foundation
                                    .singleton(
                                        |s| &mut s.current_device,
                                        SyntheticObjectKind::Device,
                                    )?,
                                (
                                    SyntheticClass::NsDateFormatter,
                                    b"dateFormatFromTemplate:options:locale:",
                                ) => intern_nsstring(b"h:mm a", &mut object_strings, &mut data)?,
                                (SyntheticClass::UiTraitCollection, b"currentTraitCollection") => {
                                    foundation.singleton(
                                        |s| &mut s.trait_collection,
                                        SyntheticObjectKind::TraitCollection,
                                    )?
                                }
                                (SyntheticClass::NsData, b"data" | b"dataWithCapacity:") => {
                                    allocate_foundation_data(&[], &mut foundation, &mut heap)?
                                }
                                (
                                    SyntheticClass::NsData,
                                    b"dataWithBytes:length:"
                                    | b"dataWithBytesNoCopy:length:"
                                    | b"dataWithBytesNoCopy:length:freeWhenDone:",
                                ) => {
                                    let src = registers[2];
                                    let len = usize::try_from(registers[3])
                                        .ok()
                                        .filter(|&n| n <= 32 * 1024 * 1024)
                                        .ok_or("NSData length exceeds budget.")?;
                                    let bytes = if len == 0 {
                                        Vec::new()
                                    } else {
                                        guest_bytes_at(
                                            src,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .and_then(|b| b.get(..len))
                                        .ok_or("Unmapped NSData source bytes.")?
                                        .to_vec()
                                    };
                                    let obj = allocate_foundation_data(
                                        &bytes,
                                        &mut foundation,
                                        &mut heap,
                                    )?;
                                    let free_when_done = match selector.as_slice() {
                                        b"dataWithBytesNoCopy:length:" => true,
                                        b"dataWithBytesNoCopy:length:freeWhenDone:" => {
                                            registers[4] != 0
                                        }
                                        _ => false,
                                    };
                                    if free_when_done && src != 0 && heap.size(src) > 0 {
                                        heap.free(src)?;
                                    }
                                    obj
                                }
                                (SyntheticClass::NsNetService, b"dataFromTXTRecordDictionary:") => {
                                    allocate_foundation_data(&[], &mut foundation, &mut heap)?
                                }
                                (
                                    SyntheticClass::NsObject,
                                    b"begin"
                                    | b"commit"
                                    | b"flush"
                                    | b"setDisableActions:"
                                    | b"setAnimationDuration:",
                                )
                                | (
                                    SyntheticClass::UiView,
                                    b"animateWithDuration:animations:completion:"
                                    | b"animateWithDuration:animations:"
                                    | b"animateWithDuration:delay:options:animations:completion:"
                                    | b"performWithoutAnimation:"
                                    | b"setAnimationsEnabled:"
                                    | b"areAnimationsEnabled",
                                ) => 0,
                                (
                                    SyntheticClass::CtFont,
                                    b"systemFontOfSize:"
                                    | b"boldSystemFontOfSize:"
                                    | b"italicSystemFontOfSize:"
                                    | b"systemFontOfSize:weight:"
                                    | b"monospacedSystemFontOfSize:weight:",
                                ) => {
                                    let size = f64::from_le_bytes(
                                        vectors[0][..8].try_into().unwrap(),
                                    );
                                    let catalog =
                                        fonts.get_or_insert_with(crate::simulator_fonts::discover);
                                    if catalog.is_empty() {
                                        return Err(
                                            "The CoreText font catalog contains no system fallback font."
                                                .into(),
                                        );
                                    }
                                    foundation.alloc(
                                        SyntheticObjectKind::Font {
                                            index: 0,
                                            size: if size.is_finite() && size > 0.0 {
                                                size
                                            } else {
                                                14.0
                                            },
                                            variations: BTreeMap::new(),
                                        },
                                        false,
                                    )?
                                }
                                (SyntheticClass::NsTimer, b"scheduledTimerWithTimeInterval:target:selector:userInfo:repeats:") => {
                                    let seconds = f64::from_bits(read_rect(&vectors)[0]);
                                    let delay = duration_ns(seconds).unwrap_or(0).max(1);
                                    let run_loop = if let Some(rl) = threads[current_tid].run_loop {
                                        rl
                                    } else {
                                        let rl = foundation.alloc(SyntheticObjectKind::RunLoop, true)?;
                                        threads[current_tid].run_loop = Some(rl);
                                        rl
                                    };
                                    let callout = imports.iter().find_map(|(&address, name)| (name == "_objc_msgSend").then_some(address))
                                        .ok_or("NSTimer callback cannot find Objective-C dispatch.")?;
                                    let timer = foundation.alloc(
                                        SyntheticObjectKind::RunLoopTimer {
                                            callout,
                                            info: registers[4],
                                            target_selector: Some((registers[2], registers[3])),
                                            deadline: guest_time_ns.checked_add(delay),
                                            interval: (registers[5] != 0).then_some(delay),
                                            valid: true,
                                        },
                                        false,
                                    )?;
                                    sync.timer_run_loop.insert(timer, run_loop);
                                    sync.run_loops.entry(run_loop).or_insert_with(RunLoopRecord::new)
                                        .timers.push(timer);
                                    timer
                                }
                                (SyntheticClass::UiPasteboard, b"generalPasteboard") => {
                                    if let Some(address) = guest_pasteboard {
                                        address
                                    } else {
                                        let address = foundation.alloc(
                                            SyntheticObjectKind::Pasteboard { string: 0 },
                                            true,
                                        )?;
                                        guest_pasteboard = Some(address);
                                        address
                                    }
                                }
                                (SyntheticClass::NsData, b"dataWithData:") => {
                                    let bytes = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Data { address, length }) => {
                                            let off = (*address - heap.base()) as usize;
                                            heap.bytes()[off..off + *length].to_vec()
                                        }
                                        _ => Vec::new(),
                                    };
                                    allocate_foundation_data(&bytes, &mut foundation, &mut heap)?
                                }
                                _ => {
                                    return Err(format!(
                                        "Unimplemented synthetic class method +[{synth_class:?} {}].",
                                        String::from_utf8_lossy(&selector)
                                    ));
                                }
                            }
                        } else if let Some(kind) = foundation
                            .objects
                            .get(&receiver)
                            .map(|obj| obj.kind.clone())
                        {
                            match (kind, selector.as_slice()) {
                                (kind, b"class") => {
                                    kind.class().address(GUEST_SYNTHETIC_CLASS_BASE)
                                }
                                (kind, b"isKindOfClass:") => {
                                    let target = SyntheticClass::from_address(
                                        registers[2],
                                        GUEST_SYNTHETIC_CLASS_BASE,
                                    );
                                    u64::from(
                                        target == Some(kind.class())
                                            || target == Some(SyntheticClass::NsObject),
                                    )
                                }
                                (SyntheticObjectKind::DisplayLink { preferred_fps, .. }, b"preferredFramesPerSecond") => preferred_fps,
                                (SyntheticObjectKind::DisplayLink { .. }, b"setPreferredFrameRateRange:") => {
                                    let max_fps = f32::from_le_bytes(vectors[1][..4].try_into().unwrap());
                                    let pref_fps = f32::from_le_bytes(vectors[2][..4].try_into().unwrap());
                                    let chosen = if pref_fps > 0.0 { pref_fps } else { max_fps };
                                    if chosen.is_finite() && chosen > 0.0
                                        && let Some(object) = foundation.objects.get_mut(&receiver)
                                        && let SyntheticObjectKind::DisplayLink { preferred_fps, .. } = &mut object.kind
                                    {
                                        *preferred_fps = chosen.round() as u64;
                                    }
                                    0
                                }
                                (SyntheticObjectKind::DisplayLink { .. }, b"setPreferredFramesPerSecond:") => {
                                    if let Some(object) = foundation.objects.get_mut(&receiver)
                                        && let SyntheticObjectKind::DisplayLink { preferred_fps, .. } = &mut object.kind
                                    {
                                        *preferred_fps = registers[2];
                                    }
                                    0
                                }
                                (SyntheticObjectKind::DisplayLink { timestamp_ns, preferred_fps, .. }, b"timestamp" | b"targetTimestamp" | b"duration") => {
                                    let duration = 1.0 / if preferred_fps == 0 { SCREEN_FPS } else { preferred_fps } as f64;
                                    let timestamp = timestamp_ns as f64 * 1e-9;
                                    let value = match selector.as_slice() {
                                        b"timestamp" => timestamp,
                                        b"targetTimestamp" => timestamp + duration,
                                        _ => duration,
                                    };
                                    vectors[0][..8].copy_from_slice(&value.to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::DisplayLink { .. }, b"addToRunLoop:forMode:" | b"removeFromRunLoop:forMode:" | b"invalidate" | b"setPaused:") => {
                                    if matches!(selector.as_slice(), b"addToRunLoop:forMode:" | b"removeFromRunLoop:forMode:")
                                        && !sync.run_loops.contains_key(&registers[2])
                                    {
                                        return Err("CADisplayLink received an unknown run loop.".into());
                                    }
                                    if let Some(object) = foundation.objects.get_mut(&receiver)
                                        && let SyntheticObjectKind::DisplayLink { run_loop, paused, invalidated, .. } = &mut object.kind
                                    {
                                        match selector.as_slice() {
                                            b"addToRunLoop:forMode:" if !*invalidated => *run_loop = Some(registers[2]),
                                            b"removeFromRunLoop:forMode:" if *run_loop == Some(registers[2]) => *run_loop = None,
                                            b"invalidate" => { *run_loop = None; *invalidated = true; }
                                            b"setPaused:" => {
                                                *paused = registers[2] != 0;
                                                if trace_flutter && trace_budget > 0 {
                                                    trace_budget -= 1;
                                                    eprintln!("[ycode-trace] CADisplayLink setPaused:{} rl={:?}", *paused, *run_loop);
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    0
                                }
                                (SyntheticObjectKind::DisplayLink { paused, .. }, b"isPaused") => u64::from(paused),
                                (SyntheticObjectKind::RunLoopTimer { valid, .. }, b"isValid") => u64::from(valid),
                                (SyntheticObjectKind::RunLoopTimer { info, .. }, b"userInfo") => info,
                                (SyntheticObjectKind::RunLoopTimer { .. }, b"invalidate") => {
                                    if let Some(SyntheticObjectKind::RunLoopTimer { valid, .. }) =
                                        foundation.objects.get_mut(&receiver).map(|object| &mut object.kind)
                                    {
                                        *valid = false;
                                    }
                                    if let Some(run_loop) = sync.timer_run_loop.remove(&receiver)
                                        && let Some(record) = sync.run_loops.get_mut(&run_loop)
                                    {
                                        record.timers.retain(|&timer| timer != receiver);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Pasteboard { string }, b"string") => string,
                                (SyntheticObjectKind::Pasteboard { string }, b"hasStrings") => {
                                    u64::from(string != 0
                                        && object_strings.get(&string)
                                            .is_some_and(|value| !value.is_empty()))
                                }
                                (SyntheticObjectKind::Pasteboard { .. }, b"setString:") => {
                                    let string = if registers[2] == 0 {
                                        0
                                    } else {
                                        let bytes = read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| guest_bytes_at(
                                                addr, readable_regions(&text, &threads, &heap, &data),
                                            ),
                                        )?;
                                        intern_nsstring(&bytes, &mut object_strings, &mut data)?
                                    };
                                    if let Some(object) = foundation.objects.get_mut(&receiver) {
                                        object.kind = SyntheticObjectKind::Pasteboard { string };
                                    }
                                    0
                                }
                                (SyntheticObjectKind::FileManager, b"fileExistsAtPath:") => {
                                    if registers[2] == 0 {
                                        0
                                    } else {
                                        let path = read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?;
                                        let in_virtual = foundation.virtual_files.contains(&path);
                                        let in_bundle = if !in_virtual
                                            && let Some(root) = &app_bundle_dir
                                            && let Ok(canon) = fs::canonicalize(
                                                simulator_darwin::resolve_guest_bundle_path(
                                                    root,
                                                    root,
                                                    String::from_utf8_lossy(&path).as_ref(),
                                                ),
                                            )
                                        {
                                            canon.starts_with(root)
                                        } else {
                                            false
                                        };
                                        u64::from(in_virtual || in_bundle)
                                    }
                                }
                                (
                                    SyntheticObjectKind::FileManager,
                                    b"enumeratorAtURL:includingPropertiesForKeys:options:errorHandler:",
                                ) => {
                                    let dir_str = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Url { path }) => {
                                            Some(String::from_utf8_lossy(path).into_owned())
                                        }
                                        _ => None,
                                    };
                                    let mut items = Vec::new();
                                    if let (Some(root), Some(dir)) = (&app_bundle_dir, dir_str)
                                        && let Ok(canon) = fs::canonicalize(
                                            simulator_darwin::resolve_guest_bundle_path(
                                                root,
                                                root,
                                                &dir,
                                            ),
                                        )
                                        && canon.starts_with(root)
                                        && let Ok(entries) = fs::read_dir(&canon)
                                    {
                                        let mut paths: Vec<_> = entries
                                            .flatten()
                                            .map(|entry| entry.path())
                                            .collect();
                                        paths.sort();
                                        for entry_path in paths {
                                            let url = foundation.alloc(
                                                SyntheticObjectKind::Url {
                                                    path: simulator_darwin::path_to_guest_posix(
                                                        &entry_path,
                                                    )
                                                    .into_bytes(),
                                                },
                                                false,
                                            )?;
                                            items.push(url);
                                        }
                                    }
                                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                                }
                                (
                                    SyntheticObjectKind::FileManager,
                                    b"createFileAtPath:contents:attributes:",
                                ) => {
                                    let path = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    foundation.virtual_files.insert(path);
                                    1
                                }
                                (
                                    SyntheticObjectKind::Url { .. },
                                    b"initWithString:"
                                    | b"initFileURLWithPath:"
                                    | b"initFileURLWithPath:isDirectory:",
                                ) => {
                                    if registers[2] == 0 {
                                        0
                                    } else {
                                        let text_bytes = read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?;
                                        if let Some(SyntheticObjectKind::Url { path }) = foundation
                                            .objects
                                            .get_mut(&receiver)
                                            .map(|o| &mut o.kind)
                                        {
                                            *path = text_bytes;
                                        }
                                        receiver
                                    }
                                }
                                (SyntheticObjectKind::Url { path }, b"scheme") => {
                                    let s = String::from_utf8_lossy(&path);
                                    let scheme = s
                                        .split_once("://")
                                        .map(|(lhs, _)| lhs)
                                        .unwrap_or("file");
                                    intern_nsstring(
                                        scheme.as_bytes(),
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                (SyntheticObjectKind::Url { path }, b"host") => {
                                    let s = String::from_utf8_lossy(&path);
                                    if let Some((_, rest)) = s.split_once("://") {
                                        let authority = rest.split('/').next().unwrap_or("");
                                        let host = authority
                                            .split(':')
                                            .next()
                                            .unwrap_or("");
                                        intern_nsstring(
                                            host.as_bytes(),
                                            &mut object_strings,
                                            &mut data,
                                        )?
                                    } else {
                                        0
                                    }
                                }
                                (SyntheticObjectKind::Url { path }, b"port") => {
                                    let s = String::from_utf8_lossy(&path);
                                    let port = s
                                        .split_once("://")
                                        .and_then(|(_, rest)| rest.split('/').next())
                                        .and_then(|auth| auth.split_once(':'))
                                        .and_then(|(_, p)| p.parse::<i64>().ok());
                                    if let Some(p) = port {
                                        foundation.alloc(
                                            SyntheticObjectKind::NumberInt(p),
                                            false,
                                        )?
                                    } else {
                                        0
                                    }
                                }
                                (SyntheticObjectKind::Url { path }, b"fileSystemRepresentation") => {
                                    let str_obj = intern_nsstring(&path, &mut object_strings, &mut data)?;
                                    str_obj + simulator_strings::UTF8_BIAS
                                }
                                (
                                    SyntheticObjectKind::Url { path },
                                    b"checkResourceIsReachableAndReturnError:",
                                ) => {
                                    let exists = foundation.virtual_files.contains(&path)
                                        || app_bundle_dir.as_ref().is_some_and(|root| {
                                            fs::canonicalize(
                                                simulator_darwin::resolve_guest_bundle_path(
                                                    root,
                                                    root,
                                                    String::from_utf8_lossy(&path).as_ref(),
                                                ),
                                            )
                                            .is_ok_and(|canon| canon.starts_with(root))
                                        });
                                    u64::from(exists)
                                }
                                (
                                    SyntheticObjectKind::Url { .. },
                                    b"setResourceValue:forKey:error:",
                                ) => 1,
                                (SyntheticObjectKind::Url { path }, b"absoluteString") => {
                                    intern_nsstring(&path, &mut object_strings, &mut data)?
                                }
                                (SyntheticObjectKind::Url { path }, b"path") => {
                                    let s = String::from_utf8_lossy(&path);
                                    let path_part = if let Some((_, rest)) = s.split_once("://") {
                                        if let Some(slash) = rest.find('/') {
                                            &rest[slash..]
                                        } else {
                                            ""
                                        }
                                    } else {
                                        s.as_ref()
                                    };
                                    intern_nsstring(
                                        path_part.as_bytes(),
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                (
                                    SyntheticObjectKind::Url { .. },
                                    b"standardizedURL" | b"URLByResolvingSymlinksInPath",
                                ) => receiver,
                                (SyntheticObjectKind::Url { path }, b"pathExtension") => {
                                    let s = std::str::from_utf8(&path).unwrap_or("");
                                    let base = s.rsplit('/').next().unwrap_or(s);
                                    let ext = base
                                        .rsplit_once('.')
                                        .filter(|(stem, _)| !stem.is_empty())
                                        .map(|(_, ext)| ext)
                                        .unwrap_or("");
                                    intern_nsstring(ext.as_bytes(), &mut object_strings, &mut data)?
                                }
                                (
                                    SyntheticObjectKind::Url { path },
                                    b"URLByDeletingLastPathComponent",
                                ) => {
                                    let s = std::str::from_utf8(&path).unwrap_or("");
                                    let trimmed = s.trim_end_matches('/');
                                    let parent = match trimmed.rsplit_once('/') {
                                        Some(("", _)) | None => b"/".to_vec(),
                                        Some((head, _)) => head.as_bytes().to_vec(),
                                    };
                                    foundation.alloc(
                                        SyntheticObjectKind::Url { path: parent },
                                        false,
                                    )?
                                }
                                (
                                    SyntheticObjectKind::Url { path },
                                    b"URLByAppendingPathComponent:",
                                ) => {
                                    let comp = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let joined = simulator_darwin::join_guest_posix_path(
                                        std::str::from_utf8(&path).unwrap_or(""),
                                        String::from_utf8_lossy(&comp).as_ref(),
                                    );
                                    foundation.alloc(
                                        SyntheticObjectKind::Url {
                                            path: joined.into_bytes(),
                                        },
                                        false,
                                    )?
                                }
                                (SyntheticObjectKind::Url { path }, b"lastPathComponent") => {
                                    let trimmed = path
                                        .strip_suffix(b"/")
                                        .unwrap_or(path.as_slice());
                                    let base = trimmed
                                        .rsplit(|&b| b == b'/')
                                        .next()
                                        .unwrap_or(trimmed);
                                    intern_nsstring(base, &mut object_strings, &mut data)?
                                }
                                (
                                    SyntheticObjectKind::Bundle { dir, .. },
                                    b"bundleURL" | b"resourceURL",
                                ) => {
                                    if let Some(dir) = dir {
                                        foundation.alloc(
                                            SyntheticObjectKind::Url {
                                                path: simulator_darwin::path_to_guest_posix(&dir)
                                                    .into_bytes(),
                                            },
                                            false,
                                        )?
                                    } else {
                                        0
                                    }
                                }
                                (
                                    SyntheticObjectKind::Bundle { dir, .. },
                                    b"bundlePath" | b"resourcePath",
                                ) => {
                                    if let Some(dir) = dir {
                                        let posix = simulator_darwin::path_to_guest_posix(&dir);
                                        intern_nsstring(
                                            posix.as_bytes(),
                                            &mut object_strings,
                                            &mut data,
                                        )?
                                    } else {
                                        0
                                    }
                                }
                                (
                                    SyntheticObjectKind::Bundle { dir, .. },
                                    b"privateFrameworksURL",
                                ) => {
                                    if let Some(dir) = dir {
                                        foundation.alloc(
                                            SyntheticObjectKind::Url {
                                                path: simulator_darwin::path_to_guest_posix(
                                                    &dir.join("Frameworks"),
                                                )
                                                .into_bytes(),
                                            },
                                            false,
                                        )?
                                    } else {
                                        0
                                    }
                                }
                                (SyntheticObjectKind::Bundle { dir, info }, b"executablePath") => {
                                    if let (Some(dir), Some(name)) = (
                                        dir,
                                        info.as_ref()
                                            .and_then(|d| d.get("CFBundleExecutable"))
                                            .and_then(plist::Value::as_string),
                                    ) {
                                        let posix =
                                            simulator_darwin::path_to_guest_posix(&dir.join(name));
                                        intern_nsstring(
                                            posix.as_bytes(),
                                            &mut object_strings,
                                            &mut data,
                                        )?
                                    } else {
                                        0
                                    }
                                }
                                (SyntheticObjectKind::Bundle { info, .. }, b"bundleIdentifier") => {
                                    if let Some(id) = info
                                        .as_ref()
                                        .and_then(|d| d.get("CFBundleIdentifier"))
                                        .and_then(plist::Value::as_string)
                                    {
                                        intern_nsstring(
                                            id.as_bytes(),
                                            &mut object_strings,
                                            &mut data,
                                        )?
                                    } else {
                                        0
                                    }
                                }
                                (SyntheticObjectKind::Bundle { info, .. }, b"infoDictionary") => {
                                    let entries = info.unwrap_or_default();
                                    foundation.alloc(
                                        SyntheticObjectKind::Dictionary { entries },
                                        false,
                                    )?
                                }
                                (
                                    SyntheticObjectKind::Bundle { dir, .. },
                                    b"pathForResource:ofType:" | b"URLForResource:withExtension:",
                                ) => {
                                    let as_url =
                                        selector.as_slice() == b"URLForResource:withExtension:";
                                    let name = if registers[2] != 0 {
                                        read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?
                                    } else {
                                        Vec::new()
                                    };
                                    let ext = if registers[3] != 0 {
                                        read_nsstring(
                                            registers[3],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?
                                    } else {
                                        Vec::new()
                                    };
                                    let filename = if ext.is_empty() {
                                        String::from_utf8_lossy(&name).into_owned()
                                    } else {
                                        format!(
                                            "{}.{}",
                                            String::from_utf8_lossy(&name),
                                            String::from_utf8_lossy(&ext)
                                        )
                                    };
                                    let found = dir.and_then(|dir| {
                                        let candidates = [
                                            dir.join(&filename),
                                            dir.join("Base.lproj").join(&filename),
                                        ];
                                        candidates.into_iter().find(|p| p.exists())
                                    });
                                    if let Some(found) = found {
                                        let bytes =
                                            simulator_darwin::path_to_guest_posix(&found).into_bytes();
                                        if as_url {
                                            foundation.alloc(
                                                SyntheticObjectKind::Url { path: bytes },
                                                false,
                                            )?
                                        } else {
                                            intern_nsstring(&bytes, &mut object_strings, &mut data)?
                                        }
                                    } else {
                                        0
                                    }
                                }
                                (
                                    SyntheticObjectKind::Bundle { info, .. },
                                    b"objectForInfoDictionaryKey:",
                                ) => {
                                    let key = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let key_str = std::str::from_utf8(&key).unwrap_or("");
                                    match info.as_ref().and_then(|d| d.get(key_str)) {
                                        Some(plist::Value::String(val)) => intern_nsstring(
                                            val.as_bytes(),
                                            &mut object_strings,
                                            &mut data,
                                        )?,
                                        Some(plist::Value::Boolean(val)) => foundation.alloc(
                                            SyntheticObjectKind::NumberBool(*val),
                                            false,
                                        )?,
                                        _ => 0,
                                    }
                                }
                                (
                                    SyntheticObjectKind::Dictionary { entries },
                                    b"objectForKey:",
                                ) => {
                                    let key = dict_key_bytes(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        &foundation,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    );
                                    let key_str = std::str::from_utf8(&key).unwrap_or("");
                                    match entries.get(key_str) {
                                        Some(plist::Value::String(val)) => intern_nsstring(
                                            val.as_bytes(),
                                            &mut object_strings,
                                            &mut data,
                                        )?,
                                        Some(plist::Value::Boolean(val)) => foundation.alloc(
                                            SyntheticObjectKind::NumberBool(*val),
                                            false,
                                        )?,
                                        _ => 0,
                                    }
                                }
                                (SyntheticObjectKind::ProcessInfo, b"arguments") => {
                                    let arg0 = intern_nsstring(
                                        argument.as_bytes(),
                                        &mut object_strings,
                                        &mut data,
                                    )?;
                                    foundation.alloc(
                                        SyntheticObjectKind::Array { items: vec![arg0] },
                                        false,
                                    )?
                                }
                                (SyntheticObjectKind::ProcessInfo, b"physicalMemory") => {
                                    4 * 1024 * 1024 * 1024
                                }
                                (
                                    SyntheticObjectKind::ProcessInfo,
                                    b"isOperatingSystemAtLeastVersion:",
                                ) => {
                                    let bytes = guest_bytes_at(
                                        registers[2],
                                        readable_regions(&text, &threads, &heap, &data),
                                    )
                                    .ok_or("Unmapped NSOperatingSystemVersion argument.")?;
                                    let major = u64_at(bytes, 0)? as i64;
                                    let minor = u64_at(bytes, 8)? as i64;
                                    let patch = u64_at(bytes, 16)? as i64;
                                    u64::from((18_i64, 5_i64, 0_i64) >= (major, minor, patch))
                                }
                                (
                                    SyntheticObjectKind::ProcessInfo,
                                    b"processorCount" | b"activeProcessorCount",
                                ) => 4,
                                (SyntheticObjectKind::ProcessInfo, b"processName") => {
                                    intern_nsstring(
                                        argument.as_bytes(),
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                (SyntheticObjectKind::Application, b"applicationState") => 0,
                                (SyntheticObjectKind::Application, b"statusBarOrientation") => 1,
                                (
                                    SyntheticObjectKind::Application,
                                    b"userInterfaceLayoutDirection",
                                ) => 0,
                                (
                                    SyntheticObjectKind::Application,
                                    b"preferredContentSizeCategory",
                                ) => intern_nsstring(
                                    b"UICTContentSizeCategoryL",
                                    &mut object_strings,
                                    &mut data,
                                )?,
                                (SyntheticObjectKind::Application, b"isStatusBarHidden") => 0,
                                (SyntheticObjectKind::Application, b"statusBarFrame") => {
                                    return_rect(&mut vectors, [0; 4]);
                                    0
                                }
                                (SyntheticObjectKind::Application, b"connectedScenes") => {
                                    let scene = foundation.singleton(
                                        |s| &mut s.window_scene,
                                        SyntheticObjectKind::WindowScene,
                                    )?;
                                    foundation.alloc(
                                        SyntheticObjectKind::MutableSet { items: vec![scene] },
                                        false,
                                    )?
                                }
                                (SyntheticObjectKind::Application, b"windows") => {
                                    let win = foundation.singleton(
                                        |s| &mut s.key_window,
                                        SyntheticObjectKind::Window,
                                    )?;
                                    foundation.alloc(
                                        SyntheticObjectKind::Array { items: vec![win] },
                                        false,
                                    )?
                                }
                                (SyntheticObjectKind::Application, b"keyWindow") => foundation
                                    .singleton(
                                        |s| &mut s.key_window,
                                        SyntheticObjectKind::Window,
                                    )?,
                                (SyntheticObjectKind::Application, b"delegate") => app_delegate,
                                (
                                    SyntheticObjectKind::Application,
                                    b"setStatusBarStyle:"
                                    | b"setStatusBarStyle:animated:"
                                    | b"setStatusBarHidden:"
                                    | b"setStatusBarHidden:withAnimation:",
                                ) => 0,
                                (SyntheticObjectKind::Window, b"windowScene") => foundation
                                    .singleton(
                                        |s| &mut s.window_scene,
                                        SyntheticObjectKind::WindowScene,
                                    )?,
                                (SyntheticObjectKind::Window | SyntheticObjectKind::WindowScene, b"screen") => {
                                    foundation.singleton(
                                        |s| &mut s.main_screen,
                                        SyntheticObjectKind::Screen,
                                    )?
                                }
                                (SyntheticObjectKind::Window, b"frame" | b"bounds") => {
                                    return_rect(&mut vectors, screen_rect);
                                    0
                                }
                                (SyntheticObjectKind::Window, b"safeAreaInsets") => {
                                    return_rect(&mut vectors, [0; 4]);
                                    0
                                }
                                (SyntheticObjectKind::Window, b"rootViewController") => {
                                    root_view_controller.unwrap_or(0)
                                }
                                (SyntheticObjectKind::Window, b"isKeyWindow") => 1,
                                (SyntheticObjectKind::WindowScene, b"activationState") => 0,
                                (SyntheticObjectKind::WindowScene, b"interfaceOrientation") => 1,
                                (SyntheticObjectKind::WindowScene, b"windows") => {
                                    let win = foundation.singleton(
                                        |s| &mut s.key_window,
                                        SyntheticObjectKind::Window,
                                    )?;
                                    foundation.alloc(
                                        SyntheticObjectKind::Array { items: vec![win] },
                                        false,
                                    )?
                                }
                                (SyntheticObjectKind::WindowScene, b"keyWindow") => foundation
                                    .singleton(
                                        |s| &mut s.key_window,
                                        SyntheticObjectKind::Window,
                                    )?,
                                (SyntheticObjectKind::TraitCollection, b"userInterfaceStyle") => 1,
                                (
                                    SyntheticObjectKind::TraitCollection,
                                    b"accessibilityContrast"
                                    | b"displayGamut"
                                    | b"layoutDirection"
                                    | b"userInterfaceIdiom"
                                    | b"horizontalSizeClass"
                                    | b"verticalSizeClass",
                                ) => 0,
                                (SyntheticObjectKind::TraitCollection, b"displayScale") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..8].copy_from_slice(&display_scale.to_le_bytes());
                                    0
                                }
                                (
                                    SyntheticObjectKind::TraitCollection,
                                    b"preferredContentSizeCategory",
                                ) => intern_nsstring(
                                    b"UICTContentSizeCategoryL",
                                    &mut object_strings,
                                    &mut data,
                                )?,
                                (
                                    SyntheticObjectKind::View { .. }
                                    | SyntheticObjectKind::ViewController { .. },
                                    b"traitCollection",
                                ) => foundation.singleton(
                                    |s| &mut s.trait_collection,
                                    SyntheticObjectKind::TraitCollection,
                                )?,
                                (SyntheticObjectKind::View { .. }, b"safeAreaInsets") => {
                                    return_rect(&mut vectors, [0; 4]);
                                    0
                                }
                                (SyntheticObjectKind::View { .. }, b"window") => foundation
                                    .singleton(
                                        |s| &mut s.key_window,
                                        SyntheticObjectKind::Window,
                                    )?,
                                (SyntheticObjectKind::Screen, b"scale" | b"nativeScale") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..8].copy_from_slice(&display_scale.to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::Screen, b"maximumFramesPerSecond") => SCREEN_FPS,
                                (
                                    SyntheticObjectKind::MutableDictionary { .. },
                                    b"init" | b"initWithCapacity:",
                                )
                                | (SyntheticObjectKind::Dictionary { .. }, b"init")
                                | (
                                    SyntheticObjectKind::MutableSet { .. },
                                    b"init" | b"initWithCapacity:",
                                )
                                | (SyntheticObjectKind::Layer, b"init")
                                | (SyntheticObjectKind::View { .. }, b"init")
                                | (SyntheticObjectKind::PlainObject, b"init")
                                | (
                                    SyntheticObjectKind::Array { .. },
                                    b"init" | b"initWithCapacity:",
                                ) => receiver,
                                (SyntheticObjectKind::View { .. }, b"initWithFrame:" | b"setFrame:" | b"setBounds:") => {
                                    let geometry = read_rect(&vectors);
                                    if let Some(SyntheticObjectKind::View { frame, bounds, .. }) =
                                        foundation.objects.get_mut(&receiver).map(|object| &mut object.kind)
                                    {
                                        if selector == b"setBounds:" {
                                            *bounds = geometry;
                                        } else {
                                            *frame = geometry;
                                            bounds[2..].copy_from_slice(&geometry[2..]);
                                        }
                                    }
                                    if selector == b"initWithFrame:" { receiver } else { 0 }
                                }
                                (SyntheticObjectKind::View { frame, bounds, .. }, b"frame" | b"bounds") => {
                                    let geometry = if selector == b"frame" { frame } else { bounds };
                                    return_rect(&mut vectors, geometry);
                                    0
                                }
                                (SyntheticObjectKind::View { autoresizing_mask, .. }, b"autoresizingMask") => autoresizing_mask,
                                (SyntheticObjectKind::View { .. }, b"setAutoresizingMask:") => {
                                    if let Some(SyntheticObjectKind::View { autoresizing_mask, .. }) =
                                        foundation.objects.get_mut(&receiver).map(|object| &mut object.kind)
                                    {
                                        *autoresizing_mask = registers[2];
                                    }
                                    0
                                }
                                (SyntheticObjectKind::View { .. }, b"addSubview:") => {
                                    retain_subview(receiver, registers[2], &mut view_hierarchy, &mut objects, &mut foundation)?;
                                    0
                                }
                                (SyntheticObjectKind::View { .. }, b"superview") =>
                                    view_hierarchy.parents.get(&receiver).copied().unwrap_or(0),
                                (SyntheticObjectKind::View { .. }, b"removeFromSuperview") => {
                                    if view_hierarchy.detach(receiver) {
                                        release_managed_reference(receiver, &mut view_hierarchy, &mut guest_views, &mut objects, &mut foundation, &mut heap)?;
                                    }
                                    0
                                }
                                (SyntheticObjectKind::View { background_color, .. }, b"backgroundColor") => background_color,
                                (SyntheticObjectKind::View { background_color, .. }, b"setBackgroundColor:") => {
                                    let color = registers[2];
                                    if color != background_color {
                                        if color != 0 && !foundation.retain(color) {
                                            return Err(format!("UIView background color {color:#x} is unknown."));
                                        }
                                        if let Some(SyntheticObjectKind::View { background_color: stored, .. }) =
                                            foundation.objects.get_mut(&receiver).map(|object| &mut object.kind)
                                        {
                                            *stored = color;
                                        }
                                        release_foundation_object(background_color, &mut foundation, &mut heap)?;
                                    }
                                    0
                                }
                                (SyntheticObjectKind::View { scroll: Some(scroll), .. }, b"contentSize" | b"contentOffset") => {
                                    let pair = if selector == b"contentSize" { scroll.size } else { scroll.offset };
                                    return_rect(&mut vectors, [pair[0], pair[1], 0, 0]);
                                    0
                                }
                                (SyntheticObjectKind::View { scroll: Some(_), .. }, b"setContentSize:" | b"setContentOffset:" | b"setDelegate:") => {
                                    if let Some(SyntheticObjectKind::View { scroll: Some(scroll), .. }) =
                                        foundation.objects.get_mut(&receiver).map(|object| &mut object.kind)
                                    {
                                        let [x, y, ..] = read_rect(&vectors);
                                        match selector.as_slice() {
                                            b"setContentSize:" => scroll.size = [x, y],
                                            b"setContentOffset:" => scroll.offset = [x, y],
                                            _ => scroll.delegate = registers[2],
                                        }
                                    }
                                    0
                                }
                                (SyntheticObjectKind::View { scroll: Some(scroll), .. }, b"delegate") => {
                                    if objects.live.contains_key(&scroll.delegate) || foundation.objects.contains_key(&scroll.delegate) { scroll.delegate } else { 0 }
                                }
                                (SyntheticObjectKind::View { layer, .. }, b"layer") => {
                                    if let Some(layer) = layer {
                                        layer
                                    } else {
                                        let address = foundation.alloc(SyntheticObjectKind::Layer, false)?;
                                        if let Some(SyntheticObjectKind::View { layer, .. }) =
                                            foundation.objects.get_mut(&receiver).map(|object| &mut object.kind)
                                        {
                                            *layer = Some(address);
                                        }
                                        address
                                    }
                                }
                                (SyntheticObjectKind::MutableSet { items }, b"count") => {
                                    items.len() as u64
                                }
                                (SyntheticObjectKind::MutableSet { items }, b"containsObject:") => {
                                    u64::from(items.contains(&registers[2]))
                                }
                                (SyntheticObjectKind::MutableSet { items }, b"anyObject") => {
                                    items.first().copied().unwrap_or(0)
                                }
                                (SyntheticObjectKind::MutableSet { items }, b"allObjects") => {
                                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                                }
                                (SyntheticObjectKind::MutableSet { .. }, b"addObject:") => {
                                    let obj = registers[2];
                                    if let Some(SyntheticObjectKind::MutableSet { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                        && !items.contains(&obj)
                                    {
                                        items.push(obj);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::MutableSet { .. }, b"removeObject:") => {
                                    let obj = registers[2];
                                    if let Some(SyntheticObjectKind::MutableSet { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        items.retain(|&item| item != obj);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::MutableSet { .. }, b"removeAllObjects") => {
                                    if let Some(SyntheticObjectKind::MutableSet { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        items.clear();
                                    }
                                    0
                                }
                                (SyntheticObjectKind::MutableSet { .. }, b"minusSet:") => {
                                    let other = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::MutableSet { items }) => {
                                            items.clone()
                                        }
                                        _ => Vec::new(),
                                    };
                                    if let Some(SyntheticObjectKind::MutableSet { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        items.retain(|item| !other.contains(item));
                                    }
                                    0
                                }
                                (SyntheticObjectKind::MutableSet { .. }, b"unionSet:") => {
                                    let other = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::MutableSet { items }) => {
                                            items.clone()
                                        }
                                        _ => Vec::new(),
                                    };
                                    if let Some(SyntheticObjectKind::MutableSet { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        for item in other {
                                            if !items.contains(&item) {
                                                items.push(item);
                                            }
                                        }
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Touch { phase, .. }, b"phase") => {
                                    phase as u64
                                }
                                (
                                    SyntheticObjectKind::Touch { x, y, .. },
                                    b"locationInView:" | b"preciseLocationInView:",
                                ) => {
                                    vectors[0][..8].copy_from_slice(&x.to_le_bytes());
                                    vectors[1][..8].copy_from_slice(&y.to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::Touch { timestamp_s, .. }, b"timestamp") => {
                                    vectors[0][..8].copy_from_slice(&timestamp_s.to_le_bytes());
                                    0
                                }
                                (
                                    SyntheticObjectKind::Touch { .. },
                                    b"force" | b"maximumPossibleForce" | b"azimuthAngleInView:",
                                ) => {
                                    vectors[0][..8].copy_from_slice(&0.0_f64.to_le_bytes());
                                    0
                                }
                                (
                                    SyntheticObjectKind::Touch { .. },
                                    b"azimuthUnitVectorInView:",
                                ) => {
                                    vectors[0][..8].copy_from_slice(&0.0_f64.to_le_bytes());
                                    vectors[1][..8].copy_from_slice(&0.0_f64.to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::Touch { .. }, b"majorRadius") => {
                                    vectors[0][..8].copy_from_slice(&20.0_f64.to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::Touch { .. }, b"majorRadiusTolerance") => {
                                    vectors[0][..8].copy_from_slice(&5.0_f64.to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::Touch { .. }, b"altitudeAngle") => {
                                    vectors[0][..8].copy_from_slice(
                                        &std::f64::consts::FRAC_PI_2.to_le_bytes(),
                                    );
                                    0
                                }
                                (
                                    SyntheticObjectKind::Touch { .. },
                                    b"type" | b"tapCount" | b"estimationUpdateIndex"
                                    | b"estimatedProperties" | b"estimatedPropertiesExpectingUpdates",
                                ) => 0,
                                (SyntheticObjectKind::Touch { .. }, b"view") => {
                                    root_controller_view
                                }
                                (SyntheticObjectKind::Touch { .. }, b"window") => {
                                    foundation.alloc(SyntheticObjectKind::Window, true)?
                                }
                                (SyntheticObjectKind::Event { timestamp_s }, b"timestamp") => {
                                    vectors[0][..8].copy_from_slice(&timestamp_s.to_le_bytes());
                                    0
                                }
                                (
                                    SyntheticObjectKind::Event { .. },
                                    b"buttonMask" | b"modifierFlags" | b"type" | b"subtype",
                                ) => 0,
                                (
                                    SyntheticObjectKind::Event { .. },
                                    b"coalescedTouchesForTouch:",
                                ) => {
                                    let touch = registers[2];
                                    let items = if touch != 0 { vec![touch] } else { Vec::new() };
                                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                                }
                                (
                                    SyntheticObjectKind::Event { .. },
                                    b"predictedTouchesForTouch:",
                                ) => {
                                    foundation.alloc(
                                        SyntheticObjectKind::Array { items: Vec::new() },
                                        false,
                                    )?
                                }
                                (SyntheticObjectKind::Array { items }, b"count") => {
                                    items.len() as u64
                                }
                                (
                                    SyntheticObjectKind::Array { items },
                                    b"objectAtIndex:" | b"objectAtIndexedSubscript:",
                                ) => {
                                    let idx = usize::try_from(registers[2])
                                        .map_err(|_| "NSArray index overflow.")?;
                                    *items.get(idx).ok_or("NSArray index out of bounds.")?
                                }
                                (SyntheticObjectKind::Array { items }, b"firstObject") => {
                                    items.first().copied().unwrap_or(0)
                                }
                                (SyntheticObjectKind::Array { items }, b"lastObject") => {
                                    items.last().copied().unwrap_or(0)
                                }
                                (SyntheticObjectKind::Array { items }, b"containsObject:") => {
                                    u64::from(items.contains(&registers[2]))
                                }
                                (SyntheticObjectKind::Array { .. }, b"addObject:") => {
                                    let obj = registers[2];
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        items.push(obj);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Thread { tid }, b"isMainThread") => {
                                    u64::from(tid == 0)
                                }
                                (
                                    SyntheticObjectKind::Thread { .. },
                                    b"setThreadPriority:"
                                    | b"setQualityOfService:"
                                    | b"setName:",
                                ) => 0,
                                (SyntheticObjectKind::Layer, b"setAllowsGroupOpacity:" | b"setContentsScale:" | b"setRasterizationScale:" | b"setFramebufferOnly:" | b"setOpaque:" | b"setPixelFormat:" | b"setColorspace:") => 0,
                                (
                                    SyntheticObjectKind::CfDictionary {
                                        entries,
                                        retains_keys,
                                        ..
                                    },
                                    b"objectForKey:" | b"objectForKeyedSubscript:" | b"valueForKey:",
                                ) => {
                                    let key = registers[2];
                                    let memory = |address| {
                                        guest_bytes_at(
                                            address,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                    };
                                    entries
                                        .iter()
                                        .find(|&&(candidate, _)| {
                                            candidate == key
                                                || (retains_keys
                                                    && cf_equal(
                                                        &foundation,
                                                        candidate,
                                                        key,
                                                        |address| {
                                                            read_nsstring(
                                                                address,
                                                                &object_strings,
                                                                &pointer_imports,
                                                                memory,
                                                            )
                                                        },
                                                    ))
                                        })
                                        .map_or(0, |&(_, val)| val)
                                }
                                (
                                    SyntheticObjectKind::CfDictionary { entries, .. },
                                    b"count",
                                ) => entries.len() as u64,
                                (
                                    SyntheticObjectKind::CfDictionary { entries, .. },
                                    b"allKeys",
                                ) => foundation.alloc(
                                    SyntheticObjectKind::Array {
                                        items: entries.iter().map(|&(k, _)| k).collect(),
                                    },
                                    false,
                                )?,
                                (
                                    SyntheticObjectKind::CfDictionary { entries, .. },
                                    b"allValues",
                                ) => foundation.alloc(
                                    SyntheticObjectKind::Array {
                                        items: entries.iter().map(|&(_, v)| v).collect(),
                                    },
                                    false,
                                )?,
                                (
                                    SyntheticObjectKind::CfDictionary { .. },
                                    b"setObject:forKey:"
                                    | b"setObject:forKeyedSubscript:"
                                    | b"setValue:forKey:",
                                ) => {
                                    let val = registers[2];
                                    let key = registers[3];
                                    if let Some(SyntheticObjectKind::CfDictionary {
                                        entries, ..
                                    }) = foundation
                                        .objects
                                        .get_mut(&receiver)
                                        .map(|o| &mut o.kind)
                                    {
                                        if let Some(idx) =
                                            entries.iter().position(|&(k, _)| k == key)
                                        {
                                            if val == 0 {
                                                entries.remove(idx);
                                            } else {
                                                entries[idx].1 = val;
                                            }
                                        } else if val != 0 {
                                            entries.push((key, val));
                                        }
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::CfDictionary { .. },
                                    b"removeObjectForKey:",
                                ) => {
                                    let key = registers[2];
                                    if let Some(SyntheticObjectKind::CfDictionary {
                                        entries, ..
                                    }) = foundation
                                        .objects
                                        .get_mut(&receiver)
                                        .map(|o| &mut o.kind)
                                    {
                                        entries.retain(|&(k, _)| k != key);
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::CfDictionary { .. },
                                    b"removeObjectsForKeys:",
                                ) => {
                                    let keys = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Array { items }) => items.clone(),
                                        _ => Vec::new(),
                                    };
                                    if let Some(SyntheticObjectKind::CfDictionary {
                                        entries, ..
                                    }) = foundation
                                        .objects
                                        .get_mut(&receiver)
                                        .map(|o| &mut o.kind)
                                    {
                                        entries.retain(|&(k, _)| !keys.contains(&k));
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::CfDictionary { .. },
                                    b"removeAllObjects",
                                ) => {
                                    if let Some(SyntheticObjectKind::CfDictionary {
                                        entries, ..
                                    }) = foundation
                                        .objects
                                        .get_mut(&receiver)
                                        .map(|o| &mut o.kind)
                                    {
                                        entries.clear();
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::MutableDictionary { entries },
                                    b"objectForKey:" | b"objectForKeyedSubscript:" | b"valueForKey:",
                                ) => {
                                    let key = dict_key_bytes(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        &foundation,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    );
                                    entries.get(&key).copied().unwrap_or(0)
                                }
                                (SyntheticObjectKind::MutableDictionary { entries }, b"count") => {
                                    entries.len() as u64
                                }
                                (
                                    SyntheticObjectKind::MutableDictionary { entries },
                                    b"allKeys",
                                ) => {
                                    let mut keys = Vec::with_capacity(entries.len());
                                    for k in entries.keys() {
                                        keys.push(intern_nsstring(
                                            k,
                                            &mut object_strings,
                                            &mut data,
                                        )?);
                                    }
                                    foundation.alloc(
                                        SyntheticObjectKind::Array { items: keys },
                                        false,
                                    )?
                                }
                                (
                                    SyntheticObjectKind::MutableDictionary { .. },
                                    b"setObject:forKey:"
                                    | b"setObject:forKeyedSubscript:"
                                    | b"setValue:forKey:",
                                ) => {
                                    let val = registers[2];
                                    let key = dict_key_bytes(
                                        registers[3],
                                        &object_strings,
                                        &pointer_imports,
                                        &foundation,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    );
                                    if let Some(SyntheticObjectKind::MutableDictionary {
                                        entries,
                                    }) = foundation
                                        .objects
                                        .get_mut(&receiver)
                                        .map(|o| &mut o.kind)
                                    {
                                        if val == 0 {
                                            entries.remove(&key);
                                        } else {
                                            entries.insert(key, val);
                                        }
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::MutableDictionary { .. },
                                    b"removeObjectForKey:",
                                ) => {
                                    let key = dict_key_bytes(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        &foundation,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    );
                                    if let Some(SyntheticObjectKind::MutableDictionary {
                                        entries,
                                    }) = foundation
                                        .objects
                                        .get_mut(&receiver)
                                        .map(|o| &mut o.kind)
                                    {
                                        entries.remove(&key);
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::AssertionHandler,
                                    b"handleFailureInMethod:object:file:lineNumber:description:",
                                ) => {
                                    let desc = if registers[6] != 0 {
                                        read_nsstring(
                                            registers[6],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )
                                        .map(|b| String::from_utf8_lossy(&b).into_owned())
                                        .unwrap_or_default()
                                    } else {
                                        String::new()
                                    };
                                    return Err(format!("Guest NSAssert failed: {desc}"));
                                }
                                (SyntheticObjectKind::Screen, b"bounds" | b"nativeBounds") => {
                                    let rect = if selector == b"nativeBounds" {
                                        [
                                            0.0,
                                            0.0,
                                            screen_width * display_scale,
                                            screen_height * display_scale,
                                        ]
                                        .map(f64::to_bits)
                                    } else {
                                        screen_rect
                                    };
                                    return_rect(&mut vectors, rect);
                                    0
                                }
                                (SyntheticObjectKind::Storyboard { root_class }, b"instantiateInitialViewController") => {
                                    if root_class != "UIViewController" {
                                        return Err(format!("Unsupported custom storyboard root class {root_class}."));
                                    }
                                    let view = foundation.alloc_view(screen_rect, false)?;
                                    foundation.alloc(SyntheticObjectKind::ViewController { view }, false)?
                                }
                                (SyntheticObjectKind::ViewController { view }, b"view") => view,
                                (SyntheticObjectKind::Data { address, .. }, b"bytes" | b"mutableBytes") => address,
                                (SyntheticObjectKind::Data { length, .. }, b"length") => length as u64,
                                (SyntheticObjectKind::Data { .. }, b"init" | b"initWithCapacity:" | b"copy" | b"copyWithZone:") => receiver,
                                (SyntheticObjectKind::Data { address, length }, b"mutableCopy") => {
                                    let off = (address - heap.base()) as usize;
                                    let bytes = heap.bytes()[off..off + length].to_vec();
                                    allocate_foundation_data(&bytes, &mut foundation, &mut heap)?
                                }
                                (SyntheticObjectKind::Data { address, .. }, b"initWithBytes:length:") => {
                                    let src = registers[2];
                                    let len = usize::try_from(registers[3])
                                        .ok()
                                        .filter(|&n| n <= 32 * 1024 * 1024)
                                        .ok_or("NSData initWithBytes length exceeds budget.")?;
                                    let bytes = if len == 0 {
                                        Vec::new()
                                    } else {
                                        guest_bytes_at(
                                            src,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .and_then(|b| b.get(..len))
                                        .ok_or("Unmapped NSData initWithBytes source.")?
                                        .to_vec()
                                    };
                                    let new_addr = heap.alloc(len, 16, false)?;
                                    let off = (new_addr - heap.base()) as usize;
                                    heap.bytes_mut()[off..off + len].copy_from_slice(&bytes);
                                    if address != 0 && heap.size(address) > 0 {
                                        heap.free(address)?;
                                    }
                                    if let Some(obj) = foundation.objects.get_mut(&receiver) {
                                        obj.kind = SyntheticObjectKind::Data {
                                            address: new_addr,
                                            length: len,
                                        };
                                    }
                                    receiver
                                }
                                (SyntheticObjectKind::Data { address, length }, b"appendBytes:length:") => {
                                    let src = registers[2];
                                    let extra_len = usize::try_from(registers[3])
                                        .ok()
                                        .filter(|&n| n <= 32 * 1024 * 1024)
                                        .ok_or("NSMutableData appendBytes length exceeds budget.")?;
                                    if extra_len > 0 {
                                        let extra = guest_bytes_at(
                                            src,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .and_then(|b| b.get(..extra_len))
                                        .ok_or("Unmapped NSMutableData appendBytes source.")?
                                        .to_vec();
                                        let new_len = length + extra_len;
                                        let old_off = (address - heap.base()) as usize;
                                        let mut combined = Vec::with_capacity(new_len);
                                        combined.extend_from_slice(&heap.bytes()[old_off..old_off + length]);
                                        combined.extend_from_slice(&extra);
                                        let new_addr = heap.alloc(new_len, 16, false)?;
                                        let new_off = (new_addr - heap.base()) as usize;
                                        heap.bytes_mut()[new_off..new_off + new_len]
                                            .copy_from_slice(&combined);
                                        if address != 0 && heap.size(address) > 0 {
                                            heap.free(address)?;
                                        }
                                        if let Some(obj) = foundation.objects.get_mut(&receiver) {
                                            obj.kind = SyntheticObjectKind::Data {
                                                address: new_addr,
                                                length: new_len,
                                            };
                                        }
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Data { address, length }, b"getBytes:length:") => {
                                    let dst = registers[2];
                                    let count = usize::try_from(registers[3]).unwrap_or(0).min(length);
                                    if count > 0 {
                                        let off = (address - heap.base()) as usize;
                                        let slice = heap.bytes()[off..off + count].to_vec();
                                        writable_slice(dst, count, &mut threads, &mut heap, &mut data)
                                            .ok_or("Unwritable NSData getBytes destination.")?
                                            .copy_from_slice(&slice);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Data { address, length }, b"getBytes:range:") => {
                                    let dst = registers[2];
                                    let start = usize::try_from(registers[3]).unwrap_or(length);
                                    let count = usize::try_from(registers[4]).unwrap_or(0);
                                    let end = start.saturating_add(count).min(length);
                                    if start < end {
                                        let off = (address - heap.base()) as usize;
                                        let slice = heap.bytes()[off + start..off + end].to_vec();
                                        writable_slice(dst, end - start, &mut threads, &mut heap, &mut data)
                                            .ok_or("Unwritable NSData getBytes:range: destination.")?
                                            .copy_from_slice(&slice);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Data { address, length }, b"isEqualToData:") => {
                                    match foundation.objects.get(&registers[2]).map(|o| &o.kind) {
                                        Some(SyntheticObjectKind::Data {
                                            address: other_addr,
                                            length: other_len,
                                        }) if *other_len == length => {
                                            let a_off = (address - heap.base()) as usize;
                                            let b_off = (*other_addr - heap.base()) as usize;
                                            u64::from(
                                                heap.bytes()[a_off..a_off + length]
                                                    == heap.bytes()[b_off..b_off + *other_len],
                                            )
                                        }
                                        _ => 0,
                                    }
                                }
                                (SyntheticObjectKind::Data { address, length }, b"subdataWithRange:") => {
                                    let start = usize::try_from(registers[2]).map_err(|_| "NSData range start overflow.")?;
                                    let count = usize::try_from(registers[3]).map_err(|_| "NSData range length overflow.")?;
                                    let end = start.checked_add(count).filter(|&end| end <= length)
                                        .ok_or("NSData range exceeds its length.")?;
                                    let offset = (address - heap.base()) as usize;
                                    let bytes = heap.bytes()[offset + start..offset + end].to_vec();
                                    allocate_foundation_data(&bytes, &mut foundation, &mut heap)?
                                }
                                (SyntheticObjectKind::Locale { .. }, b"initWithLocaleIdentifier:") => {
                                    let memory = |address| guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data));
                                    let identifier = read_nsstring(registers[2], &object_strings, &pointer_imports, memory)?;
                                    if let Some(object) = foundation.objects.get_mut(&receiver) {
                                        object.kind = SyntheticObjectKind::Locale { identifier };
                                    }
                                    receiver
                                }
                                (SyntheticObjectKind::Locale { identifier }, b"localeIdentifier" | b"languageCode" | b"countryCode" | b"scriptCode" | b"variantCode" | b"objectForKey:") => {
                                    let key = if selector == b"objectForKey:" {
                                        let memory = |address| guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data));
                                        read_nsstring(registers[2], &object_strings, &pointer_imports, memory)?
                                    } else {
                                        selector.clone()
                                    };
                                    if let Some(value) = locale_component(&identifier, &key) {
                                        intern_nsstring(value, &mut object_strings, &mut data)?
                                    } else {
                                        0
                                    }
                                }
                                (
                                    SyntheticObjectKind::NotificationCenter,
                                    b"addObserver:selector:name:object:",
                                ) => {
                                    let obs_selector = if registers[3] != 0 {
                                        guest_string(registers[3])?.to_vec()
                                    } else {
                                        Vec::new()
                                    };
                                    let notif_name = if registers[4] != 0 {
                                        read_nsstring(
                                            registers[4],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?
                                    } else {
                                        Vec::new()
                                    };
                                    foundation.observers.push(NotificationObserver {
                                        observer: registers[2],
                                        selector: obs_selector,
                                        name: notif_name,
                                        object: registers[5],
                                    });
                                    0
                                }
                                (
                                    SyntheticObjectKind::NotificationCenter,
                                    b"addObserverForName:object:queue:usingBlock:",
                                ) => {
                                    let token = foundation
                                        .alloc(SyntheticObjectKind::PlainObject, false)?;
                                    let notif_name = if registers[2] != 0 {
                                        read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?
                                    } else {
                                        Vec::new()
                                    };
                                    foundation.observers.push(NotificationObserver {
                                        observer: token,
                                        selector: Vec::new(),
                                        name: notif_name,
                                        object: registers[3],
                                    });
                                    token
                                }
                                (
                                    SyntheticObjectKind::NotificationCenter,
                                    b"removeObserver:" | b"removeObserver:name:object:",
                                ) => {
                                    let target = registers[2];
                                    foundation.observers.retain(|obs| obs.observer != target);
                                    0
                                }
                                (
                                    SyntheticObjectKind::NotificationCenter,
                                    b"postNotificationName:object:userInfo:"
                                    | b"postNotificationName:object:"
                                    | b"postNotification:",
                                ) => 0,
                                (
                                    SyntheticObjectKind::GestureRecognizer,
                                    b"init" | b"initWithTarget:action:",
                                ) => receiver,
                                (
                                    SyntheticObjectKind::GestureRecognizer,
                                    b"setDelegate:"
                                    | b"setAllowedScrollTypesMask:"
                                    | b"setAllowedTouchTypes:"
                                    | b"setEnabled:"
                                    | b"setCancelsTouchesInView:"
                                    | b"setDelaysTouchesBegan:"
                                    | b"setDelaysTouchesEnded:"
                                    | b"setNumberOfTapsRequired:"
                                    | b"setNumberOfTouchesRequired:"
                                    | b"setMinimumPressDuration:"
                                    | b"requireGestureRecognizerToFail:",
                                ) => 0,
                                (SyntheticObjectKind::GestureRecognizer, b"isEnabled") => 1,
                                (SyntheticObjectKind::GestureRecognizer, b"state" | b"view") => 0,
                                (SyntheticObjectKind::Device, b"systemVersion") => {
                                    intern_nsstring(b"18.5", &mut object_strings, &mut data)?
                                }
                                (
                                    SyntheticObjectKind::Font { index, .. },
                                    b"familyName" | b"fontName",
                                ) => {
                                    let catalog =
                                        fonts.get_or_insert_with(crate::simulator_fonts::discover);
                                    let descriptor = &catalog[index.min(catalog.len().saturating_sub(1))];
                                    let text_val = if selector == b"familyName" {
                                        &descriptor.family
                                    } else {
                                        &descriptor.postscript_name
                                    };
                                    intern_nsstring(
                                        text_val.as_bytes(),
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                (SyntheticObjectKind::Font { size, .. }, b"pointSize") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..8].copy_from_slice(&size.to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::Device, b"systemName") => {
                                    intern_nsstring(b"iOS", &mut object_strings, &mut data)?
                                }
                                (SyntheticObjectKind::Device, b"model" | b"name") => {
                                    intern_nsstring(b"iPhone", &mut object_strings, &mut data)?
                                }
                                (
                                    SyntheticObjectKind::Device,
                                    b"userInterfaceIdiom" | b"orientation",
                                ) => 0,
                                (
                                    SyntheticObjectKind::View { .. },
                                    b"addGestureRecognizer:" | b"removeGestureRecognizer:",
                                ) => 0,
                                (SyntheticObjectKind::NumberBool(flag), b"boolValue") => {
                                    u64::from(flag)
                                }
                                (
                                    SyntheticObjectKind::NumberBool(flag),
                                    b"charValue"
                                    | b"unsignedCharValue"
                                    | b"shortValue"
                                    | b"unsignedShortValue"
                                    | b"intValue"
                                    | b"integerValue"
                                    | b"longValue"
                                    | b"longLongValue"
                                    | b"unsignedIntValue"
                                    | b"unsignedIntegerValue"
                                    | b"unsignedLongValue"
                                    | b"unsignedLongLongValue",
                                ) => u64::from(flag),
                                (SyntheticObjectKind::NumberBool(flag), b"stringValue") => {
                                    intern_nsstring(
                                        if flag { b"1" } else { b"0" },
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                (SyntheticObjectKind::NumberBool(flag), b"doubleValue") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..8]
                                        .copy_from_slice(&(if flag { 1.0_f64 } else { 0.0 }).to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::NumberBool(flag), b"floatValue") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..4]
                                        .copy_from_slice(&(if flag { 1.0_f32 } else { 0.0 }).to_le_bytes());
                                    0
                                }
                                (
                                    SyntheticObjectKind::NumberInt(v),
                                    b"charValue"
                                    | b"unsignedCharValue"
                                    | b"shortValue"
                                    | b"unsignedShortValue"
                                    | b"intValue"
                                    | b"integerValue"
                                    | b"longValue"
                                    | b"longLongValue"
                                    | b"unsignedIntValue"
                                    | b"unsignedIntegerValue"
                                    | b"unsignedLongValue"
                                    | b"unsignedLongLongValue",
                                ) => v as u64,
                                (SyntheticObjectKind::NumberInt(v), b"stringValue") => {
                                    intern_nsstring(
                                        v.to_string().as_bytes(),
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                (SyntheticObjectKind::NumberInt(v), b"boolValue") => {
                                    u64::from(v != 0)
                                }
                                (SyntheticObjectKind::NumberInt(v), b"doubleValue") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..8].copy_from_slice(&(v as f64).to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::NumberInt(v), b"floatValue") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..4].copy_from_slice(&(v as f32).to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::NumberFloat(v), b"doubleValue") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..8].copy_from_slice(&v.to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::NumberFloat(v), b"floatValue") => {
                                    vectors[0] = [0; 16];
                                    vectors[0][..4].copy_from_slice(&(v as f32).to_le_bytes());
                                    0
                                }
                                (SyntheticObjectKind::NumberFloat(v), b"stringValue") => {
                                    intern_nsstring(
                                        v.to_string().as_bytes(),
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                (
                                    SyntheticObjectKind::NumberFloat(v),
                                    b"charValue"
                                    | b"unsignedCharValue"
                                    | b"shortValue"
                                    | b"unsignedShortValue"
                                    | b"intValue"
                                    | b"integerValue"
                                    | b"longValue"
                                    | b"longLongValue"
                                    | b"unsignedIntValue"
                                    | b"unsignedIntegerValue"
                                    | b"unsignedLongValue"
                                    | b"unsignedLongLongValue",
                                ) => (v as i64) as u64,
                                (SyntheticObjectKind::NumberFloat(v), b"boolValue") => {
                                    u64::from(v != 0.0)
                                }
                                (_, b"isEqual:") => u64::from(receiver == registers[2]),
                                (SyntheticObjectKind::PointerArray { items }, b"allObjects") => {
                                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                                }
                                (
                                    SyntheticObjectKind::Array { items }
                                    | SyntheticObjectKind::MutableSet { items },
                                    b"countByEnumeratingWithState:objects:count:",
                                ) => {
                                    let state_ptr = registers[2];
                                    let stackbuf_ptr = registers[3];
                                    let max_count = registers[4] as usize;
                                    let state = guest_bytes_at(
                                        state_ptr,
                                        readable_regions(&text, &threads, &heap, &data),
                                    )
                                    .and_then(|bytes| u64_at(bytes, 0).ok())
                                    .ok_or("Unmapped NSFastEnumerationState.")?;
                                    let start = usize::try_from(state).unwrap_or(items.len());
                                    if start >= items.len() || max_count == 0 {
                                        0
                                    } else {
                                        let batch = (items.len() - start).min(max_count);
                                        let buf = writable_slice(
                                            stackbuf_ptr,
                                            batch * 8,
                                            &mut threads,
                                            &mut heap,
                                            &mut data,
                                        )
                                        .ok_or("Unmapped NSFastEnumeration buffer.")?;
                                        for (i, &item) in
                                            items[start..start + batch].iter().enumerate()
                                        {
                                            buf[i * 8..(i + 1) * 8]
                                                .copy_from_slice(&item.to_le_bytes());
                                        }
                                        let state_bytes = writable_slice(
                                            state_ptr,
                                            24,
                                            &mut threads,
                                            &mut heap,
                                            &mut data,
                                        )
                                        .ok_or("Unwritable NSFastEnumerationState.")?;
                                        state_bytes[0..8]
                                            .copy_from_slice(&((start + batch) as u64).to_le_bytes());
                                        state_bytes[8..16]
                                            .copy_from_slice(&stackbuf_ptr.to_le_bytes());
                                        state_bytes[16..24]
                                            .copy_from_slice(&enum_mutation_guard_addr.to_le_bytes());
                                        batch as u64
                                    }
                                }
                                (
                                    SyntheticObjectKind::Array { items },
                                    b"copy"
                                    | b"copyWithZone:"
                                    | b"mutableCopy"
                                    | b"mutableCopyWithZone:",
                                ) => foundation.alloc(SyntheticObjectKind::Array { items }, false)?,
                                (SyntheticObjectKind::Array { items }, b"indexOfObject:") => items
                                    .iter()
                                    .position(|&x| x == registers[2])
                                    .map_or(i64::MAX as u64, |i| i as u64),
                                (
                                    SyntheticObjectKind::Array { .. },
                                    b"insertObject:atIndex:",
                                ) => {
                                    let obj = registers[2];
                                    let idx = registers[3] as usize;
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        let pos = idx.min(items.len());
                                        items.insert(pos, obj);
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::Array { .. },
                                    b"initWithArray:",
                                ) => {
                                    let other = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Array { items }) => items.clone(),
                                        _ => Vec::new(),
                                    };
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        *items = other;
                                    }
                                    receiver
                                }
                                (
                                    SyntheticObjectKind::Array { items },
                                    b"isEqualToArray:",
                                ) => {
                                    let other = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Array { items }) => Some(items),
                                        _ => None,
                                    };
                                    u64::from(other == Some(&items))
                                }
                                (
                                    SyntheticObjectKind::Array { .. },
                                    b"replaceObjectAtIndex:withObject:"
                                    | b"setObject:atIndexedSubscript:",
                                ) => {
                                    let (idx, obj) = if selector == b"setObject:atIndexedSubscript:"
                                    {
                                        (registers[3] as usize, registers[2])
                                    } else {
                                        (registers[2] as usize, registers[3])
                                    };
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        if idx < items.len() {
                                            items[idx] = obj;
                                        } else if idx == items.len() {
                                            items.push(obj);
                                        }
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Array { .. }, b"removeObject:") => {
                                    let target = registers[2];
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        items.retain(|&x| x != target);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Array { .. }, b"removeObjectAtIndex:") => {
                                    let idx = registers[2] as usize;
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                        && idx < items.len()
                                    {
                                        items.remove(idx);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Array { .. }, b"removeLastObject") => {
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        items.pop();
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Array { .. }, b"removeAllObjects") => {
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        items.clear();
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Array { .. }, b"addObjectsFromArray:") => {
                                    let other = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Array { items }) => items.clone(),
                                        _ => Vec::new(),
                                    };
                                    if let Some(SyntheticObjectKind::Array { items }) =
                                        foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        items.extend(other);
                                    }
                                    0
                                }
                                (SyntheticObjectKind::Array { items }, b"subarrayWithRange:") => {
                                    let loc = (registers[2] as usize).min(items.len());
                                    let len = (registers[3] as usize).min(items.len() - loc);
                                    foundation.alloc(
                                        SyntheticObjectKind::Array {
                                            items: items[loc..loc + len].to_vec(),
                                        },
                                        false,
                                    )?
                                }
                                (
                                    SyntheticObjectKind::MutableDictionary { entries },
                                    b"copy"
                                    | b"copyWithZone:"
                                    | b"mutableCopy"
                                    | b"mutableCopyWithZone:",
                                ) => foundation.alloc(
                                    SyntheticObjectKind::MutableDictionary { entries },
                                    false,
                                )?,
                                (
                                    SyntheticObjectKind::MutableDictionary { entries },
                                    b"allValues",
                                ) => foundation.alloc(
                                    SyntheticObjectKind::Array {
                                        items: entries.values().copied().collect(),
                                    },
                                    false,
                                )?,
                                (
                                    SyntheticObjectKind::MutableDictionary { .. },
                                    b"removeAllObjects",
                                ) => {
                                    if let Some(SyntheticObjectKind::MutableDictionary {
                                        entries,
                                    }) = foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        entries.clear();
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::MutableDictionary { .. },
                                    b"removeObjectsForKeys:",
                                ) => {
                                    let keys = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Array { items }) => items.clone(),
                                        _ => Vec::new(),
                                    };
                                    for k_ptr in keys {
                                        let key = dict_key_bytes(
                                            k_ptr,
                                            &object_strings,
                                            &pointer_imports,
                                            &foundation,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        );
                                        if let Some(SyntheticObjectKind::MutableDictionary {
                                            entries,
                                        }) = foundation
                                            .objects
                                            .get_mut(&receiver)
                                            .map(|o| &mut o.kind)
                                        {
                                            entries.remove(&key);
                                        }
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::MutableDictionary { .. },
                                    b"initWithDictionary:",
                                ) => {
                                    let other = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::MutableDictionary {
                                            entries,
                                        }) => entries.clone(),
                                        _ => BTreeMap::new(),
                                    };
                                    if let Some(SyntheticObjectKind::MutableDictionary {
                                        entries,
                                    }) = foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        *entries = other;
                                    }
                                    receiver
                                }
                                (
                                    SyntheticObjectKind::MutableDictionary { .. },
                                    b"addEntriesFromDictionary:",
                                ) => {
                                    let other = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::MutableDictionary {
                                            entries,
                                        }) => entries.clone(),
                                        _ => BTreeMap::new(),
                                    };
                                    if let Some(SyntheticObjectKind::MutableDictionary {
                                        entries,
                                    }) = foundation.objects.get_mut(&receiver).map(|o| &mut o.kind)
                                    {
                                        entries.extend(other);
                                    }
                                    0
                                }
                                (
                                    SyntheticObjectKind::MutableSet { items },
                                    b"copy"
                                    | b"copyWithZone:"
                                    | b"mutableCopy"
                                    | b"mutableCopyWithZone:",
                                ) => foundation
                                    .alloc(SyntheticObjectKind::MutableSet { items }, false)?,
                                (
                                    SyntheticObjectKind::View { .. }
                                    | SyntheticObjectKind::Window,
                                    b"subviews",
                                ) => {
                                    let items = view_hierarchy
                                        .children
                                        .get(&receiver)
                                        .cloned()
                                        .unwrap_or_default();
                                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                                }
                                (
                                    SyntheticObjectKind::View { .. }
                                    | SyntheticObjectKind::Window,
                                    b"convertRect:toView:"
                                    | b"convertRect:fromView:"
                                    | b"convertRect:toCoordinateSpace:"
                                    | b"convertRect:fromCoordinateSpace:"
                                    | b"convertPoint:toView:"
                                    | b"convertPoint:fromView:"
                                    | b"convertPoint:toCoordinateSpace:"
                                    | b"convertPoint:fromCoordinateSpace:",
                                ) => 0,
                                (
                                    _,
                                    b"copy"
                                    | b"copyWithZone:"
                                    | b"mutableCopy"
                                    | b"mutableCopyWithZone:"
                                    | b"self"
                                    | b"retain"
                                    | b"autorelease"
                                    | b"hash",
                                ) => receiver,
                                (_, b"description" | b"debugDescription") => {
                                    intern_nsstring(b"<object>", &mut object_strings, &mut data)?
                                }
                                (kind, _) => {
                                    let memory = |address| {
                                        guest_bytes_at(
                                            address,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                    };
                                    let mut synth_cur = Some(kind.class());
                                    let mut cat_method = None;
                                    while let Some(sc) = synth_cur {
                                        if let Some((inst_lists, _)) = synthetic_categories.get(&sc)
                                        {
                                            for &list in inst_lists.iter().rev() {
                                                if let Some((_, addr)) =
                                                    find_method_in_list(list, &selector, &memory)?
                                                {
                                                    cat_method = Some(addr);
                                                    break;
                                                }
                                            }
                                        }
                                        if cat_method.is_some() {
                                            break;
                                        }
                                        synth_cur = sc.superclass();
                                    }
                                    if let Some(entry) = cat_method {
                                        pc = entry;
                                        continue;
                                    }
                                    if matches!(
                                        kind,
                                        SyntheticObjectKind::PlainObject
                                            | SyntheticObjectKind::Layer
                                            | SyntheticObjectKind::View { .. }
                                            | SyntheticObjectKind::Window
                                            | SyntheticObjectKind::ViewController { .. }
                                            | SyntheticObjectKind::Application
                                            | SyntheticObjectKind::WindowScene
                                            | SyntheticObjectKind::Screen
                                            | SyntheticObjectKind::Device
                                            | SyntheticObjectKind::GestureRecognizer
                                    ) {
                                        0
                                    } else {
                                        return Err(format!(
                                            "Unimplemented synthetic instance method -[{:?} {}].",
                                            kind.class(),
                                            String::from_utf8_lossy(&selector)
                                        ));
                                    }
                                }
                            }
                        } else if object_strings.contains_key(&receiver)
                            || is_cfstring(receiver, &pointer_imports)
                        {
                            let mutable = data.iter().any(|segment| segment.address == receiver && segment.writable);
                            match selector.as_slice() {
                                b"UTF8String" => {
                                    if object_strings.contains_key(&receiver) {
                                        receiver + simulator_strings::UTF8_BIAS
                                    } else {
                                        let cf = guest_bytes_at(
                                            receiver,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .ok_or("Unmapped CFString literal.")?;
                                        u64_at(cf, 16)?
                                    }
                                }
                                b"length" => {
                                    let bytes = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    String::from_utf8_lossy(&bytes).encode_utf16().count() as u64
                                }
                                b"copy" | b"copyWithZone:" if mutable => {
                                    let value = object_strings[&receiver].clone();
                                    intern_nsstring(&value, &mut object_strings, &mut data)?
                                }
                                b"mutableCopy" | b"mutableCopyWithZone:" => {
                                    let value = read_nsstring(receiver, &object_strings, &pointer_imports, |addr| {
                                        guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                                    })?;
                                    allocate_nsstring(&value, true, &mut object_strings, &mut data)?
                                }
                                b"setString:" | b"replaceCharactersInRange:withString:" if mutable => {
                                    let in_range = selector != b"setString:";
                                    let argument = if in_range { registers[4] } else { registers[2] };
                                    let replacement = read_nsstring(argument, &object_strings, &pointer_imports, |addr| {
                                        guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                                    })?;
                                    let value = if in_range {
                                        let mut units: Vec<_> = String::from_utf8_lossy(&object_strings[&receiver])
                                            .encode_utf16().collect();
                                        let start = (registers[2] as usize).min(units.len());
                                        let end = start.saturating_add(registers[3] as usize).min(units.len());
                                        units.splice(start..end, String::from_utf8_lossy(&replacement).encode_utf16());
                                        String::from_utf16_lossy(&units).into_bytes()
                                    } else {
                                        replacement
                                    };
                                    replace_nsstring(receiver, value, &mut object_strings, &mut data)?;
                                    0
                                }
                                b"copy" | b"copyWithZone:"
                                | b"init"
                                | b"string"
                                | b"description"
                                | b"debugDescription"
                                | b"self"
                                | b"stringByAddingPercentEncodingWithAllowedCharacters:" => receiver,
                                b"setAttributes:range:" | b"addAttribute:value:range:" | b"addAttributes:range:" => 0,
                                b"containsString:" => {
                                    let a = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    if registers[2] == 0 {
                                        0
                                    } else if let Ok(b) = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    ) {
                                        u64::from(
                                            !b.is_empty()
                                                && a.windows(b.len()).any(|window| window == b.as_slice()),
                                        )
                                    } else {
                                        0
                                    }
                                }
                                b"initWithData:encoding:" => {
                                    let bytes = match foundation
                                        .objects
                                        .get(&registers[2])
                                        .map(|o| &o.kind)
                                    {
                                        Some(SyntheticObjectKind::Data { address, length }) => {
                                            let off = (*address - heap.base()) as usize;
                                            heap.bytes()[off..off + *length].to_vec()
                                        }
                                        _ => Vec::new(),
                                    };
                                    intern_nsstring(&bytes, &mut object_strings, &mut data)?
                                }
                                b"initWithBytes:length:encoding:" => {
                                    let src = registers[2];
                                    let len = usize::try_from(registers[3])
                                        .ok()
                                        .filter(|&n| n < STRING_SLOT_BYTES as usize)
                                        .ok_or("NSString initWithBytes length exceeds budget.")?;
                                    let bytes = if len == 0 {
                                        Vec::new()
                                    } else {
                                        guest_bytes_at(
                                            src,
                                            readable_regions(&text, &threads, &heap, &data),
                                        )
                                        .and_then(|b| b.get(..len))
                                        .ok_or("Unmapped NSString initWithBytes source.")?
                                        .to_vec()
                                    };
                                    intern_nsstring(&bytes, &mut object_strings, &mut data)?
                                }
                                b"initWithUTF8String:" => {
                                    let bytes = guest_string(registers[2])?.to_vec();
                                    intern_nsstring(&bytes, &mut object_strings, &mut data)?
                                }
                                b"initWithString:" | b"initWithString:attributes:" | b"initWithAttributedString:" => {
                                    if registers[2] == 0 {
                                        intern_nsstring(b"", &mut object_strings, &mut data)?
                                    } else {
                                        let bytes = read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?;
                                        intern_nsstring(&bytes, &mut object_strings, &mut data)?
                                    }
                                }
                                b"lengthOfBytesUsingEncoding:" => {
                                    let bytes = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    bytes.len() as u64
                                }
                                b"hasPrefix:" | b"hasSuffix:" => {
                                    let a = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let b = if registers[2] == 0 {
                                        Vec::new()
                                    } else {
                                        read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?
                                    };
                                    u64::from(if selector == b"hasPrefix:" {
                                        a.starts_with(&b)
                                    } else {
                                        a.ends_with(&b)
                                    })
                                }
                                b"isEqual:" => {
                                    if registers[2] == 0 {
                                        0
                                    } else if object_strings.contains_key(&registers[2])
                                        || is_cfstring(registers[2], &pointer_imports)
                                    {
                                        let a = read_nsstring(
                                            receiver,
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?;
                                        let b = read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?;
                                        u64::from(a == b)
                                    } else {
                                        0
                                    }
                                }
                                b"dataUsingEncoding:" | b"dataUsingEncoding:allowLossyConversion:" => {
                                    let bytes = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    allocate_foundation_data(&bytes, &mut foundation, &mut heap)?
                                }
                                b"class" => {
                                    (if mutable { SyntheticClass::NsMutableString } else { SyntheticClass::NsString })
                                        .address(GUEST_SYNTHETIC_CLASS_BASE)
                                }
                                b"isKindOfClass:" => {
                                    let target = SyntheticClass::from_address(
                                        registers[2],
                                        GUEST_SYNTHETIC_CLASS_BASE,
                                    );
                                    u64::from(matches!(
                                        target,
                                        Some(SyntheticClass::NsString | SyntheticClass::NsObject)
                                    ) || (mutable && target == Some(SyntheticClass::NsMutableString)))
                                }
                                b"isEqualToString:" => {
                                    if registers[2] == 0 {
                                        0
                                    } else {
                                        let a = read_nsstring(
                                            receiver,
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?;
                                        if let Ok(b) = read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        ) {
                                            u64::from(a == b)
                                        } else {
                                            0
                                        }
                                    }
                                }
                                b"rangeOfString:" => {
                                    let haystack = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let needle = if registers[2] == 0 {
                                        Vec::new()
                                    } else {
                                        read_nsstring(
                                            registers[2],
                                            &object_strings,
                                            &pointer_imports,
                                            |addr| {
                                                guest_bytes_at(
                                                    addr,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            },
                                        )?
                                    };
                                    if needle.is_empty() {
                                        registers[1] = 0;
                                        u64::MAX
                                    } else if let Some(pos) = haystack
                                        .windows(needle.len())
                                        .position(|window| window == needle.as_slice())
                                    {
                                        registers[1] = needle.len() as u64;
                                        pos as u64
                                    } else {
                                        registers[1] = 0;
                                        u64::MAX
                                    }
                                }
                                b"stringByAppendingPathComponent:" => {
                                    let a = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let b = read_nsstring(
                                        registers[2],
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let joined = simulator_darwin::join_guest_posix_path(
                                        String::from_utf8_lossy(&a).as_ref(),
                                        String::from_utf8_lossy(&b).as_ref(),
                                    );
                                    intern_nsstring(
                                        joined.as_bytes(),
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                b"boolValue" => {
                                    let bytes = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let trimmed = String::from_utf8_lossy(&bytes);
                                    let trimmed = trimmed.trim_start();
                                    let first = trimmed.bytes().next().unwrap_or(0);
                                    u64::from(matches!(
                                        first,
                                        b'Y' | b'y' | b'T' | b't' | b'1'..=b'9'
                                    ))
                                }
                                b"substringFromIndex:" => {
                                    let bytes = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let idx = usize::try_from(registers[2])
                                        .unwrap_or(bytes.len())
                                        .min(bytes.len());
                                    intern_nsstring(&bytes[idx..], &mut object_strings, &mut data)?
                                }
                                b"substringToIndex:" => {
                                    let bytes = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let idx = usize::try_from(registers[2])
                                        .unwrap_or(bytes.len())
                                        .min(bytes.len());
                                    intern_nsstring(&bytes[..idx], &mut object_strings, &mut data)?
                                }
                                b"substringWithRange:" => {
                                    let bytes = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let loc = usize::try_from(registers[2])
                                        .unwrap_or(bytes.len())
                                        .min(bytes.len());
                                    let len = usize::try_from(registers[3])
                                        .unwrap_or(0)
                                        .min(bytes.len() - loc);
                                    intern_nsstring(
                                        &bytes[loc..loc + len],
                                        &mut object_strings,
                                        &mut data,
                                    )?
                                }
                                b"rangeOfComposedCharacterSequencesForRange:"
                                | b"rangeOfComposedCharacterSequenceAtIndex:" => {
                                    let bytes = read_nsstring(
                                        receiver, &object_strings, &pointer_imports, |addr| {
                                            guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                                        },
                                    )?;
                                    let length = if selector == b"rangeOfComposedCharacterSequenceAtIndex:" {
                                        1
                                    } else {
                                        registers[3] as usize
                                    };
                                    let (start, len) = simulator_strings::composed_range(
                                        &String::from_utf8_lossy(&bytes), registers[2] as usize, length,
                                    );
                                    registers[1] = len as u64;
                                    start as u64
                                }
                                b"characterAtIndex:" => {
                                    let bytes = read_nsstring(
                                        receiver,
                                        &object_strings,
                                        &pointer_imports,
                                        |addr| {
                                            guest_bytes_at(
                                                addr,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        },
                                    )?;
                                    let idx = usize::try_from(registers[2]).unwrap_or(usize::MAX);
                                    u64::from(String::from_utf8_lossy(&bytes).encode_utf16().nth(idx).unwrap_or(0))
                                }
                                _ => {
                                    return Err(format!(
                                        "Unimplemented NSString selector {}.",
                                        String::from_utf8_lossy(&selector)
                                    ));
                                }
                            }
                        } else if classes.contains_key(&receiver) {
                            if selector.as_slice() == b"class" {
                                receiver
                            } else {
                                let memory = |address| {
                                    guest_bytes_at(
                                        address,
                                        readable_regions(&text, &threads, &heap, &data),
                                    )
                                };
                                let mut current = receiver;
                                let mut method = None;
                                for _ in 0..256 {
                                    let record = classes
                                        .get(&current)
                                        .ok_or("Objective-C class is not registered.")?;
                                    for &list in record.category_class_methods.iter().rev() {
                                        if let Some((_, address)) =
                                            find_method_in_list(list, &selector, &memory)?
                                        {
                                            method = Some(address);
                                            break;
                                        }
                                    }
                                    if method.is_some() {
                                        break;
                                    }
                                    if record.metaclass_read_only != 0
                                        && let Some((_, address)) = guest_method_in_ro(
                                            record.metaclass_read_only,
                                            &selector,
                                            memory,
                                        )?
                                    {
                                        method = Some(address);
                                        break;
                                    }
                                    let Some(parent) = parent_class(current)? else {
                                        break;
                                    };
                                    current = parent;
                                }
                                pc = method.ok_or_else(|| {
                                    format!(
                                        "Unimplemented Objective-C class selector +[{} {}].",
                                        String::from_utf8_lossy(&classes[&receiver].name),
                                        String::from_utf8_lossy(&selector)
                                    )
                                })?;
                                continue;
                            }
                        } else if block_references.contains_key(&receiver)
                            || pointer_imports
                                .get(&receiver)
                                .is_some_and(|s| s == "__NSConcreteGlobalBlock")
                            || guest_bytes_at(
                                receiver,
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .is_some_and(|isa| {
                                isa == synthetic_globals["__NSConcreteStackBlock"]
                                    || isa == synthetic_globals["__NSConcreteGlobalBlock"]
                                    || isa == synthetic_globals["__NSConcreteMallocBlock"]
                            })
                        {
                            match selector.as_slice() {
                                b"copy" | b"copyWithZone:" => {
                                    if let Some(count) = block_references.get_mut(&receiver) {
                                        *count = count
                                            .checked_add(1)
                                            .ok_or("Guest block reference count overflow.")?;
                                        receiver
                                    } else if pointer_imports
                                        .get(&receiver)
                                        .is_some_and(|s| s == "__NSConcreteGlobalBlock")
                                    {
                                        receiver
                                    } else {
                                        let memory = |address| {
                                            guest_bytes_at(
                                                address,
                                                readable_regions(&text, &threads, &heap, &data),
                                            )
                                        };
                                        let bytes = memory(receiver).ok_or("Unmapped guest block.")?;
                                        let isa = u64_at(bytes, 0)?;
                                        if isa == synthetic_globals["__NSConcreteGlobalBlock"] {
                                            receiver
                                        } else {
                                            let flags = u32_at(bytes, 8)?;
                                            let descriptor = memory(u64_at(bytes, 24)?)
                                                .ok_or("Unmapped guest block descriptor.")?;
                                            let helper = if flags & BLOCK_HAS_COPY_DISPOSE != 0 {
                                                Some(u64_at(descriptor, 16)?)
                                            } else {
                                                None
                                            };
                                            let size = usize::try_from(u64_at(descriptor, 8)?)
                                                .map_err(|_| "Guest block size overflow.")?;
                                            let mut copy = bytes
                                                .get(..size)
                                                .filter(|b| b.len() >= 32)
                                                .ok_or("Invalid guest block size.")?
                                                .to_vec();
                                            copy[..8].copy_from_slice(
                                                &synthetic_globals["__NSConcreteMallocBlock"]
                                                    .to_le_bytes(),
                                            );
                                            copy[8..12].copy_from_slice(
                                                &(flags | BLOCK_NEEDS_FREE).to_le_bytes(),
                                            );
                                            let address = heap.alloc(size, 16, false)?;
                                            let offset = (address - heap.base()) as usize;
                                            heap.bytes_mut()[offset..offset + size]
                                                .copy_from_slice(&copy);
                                            block_references.insert(address, 1);
                                            if let Some(helper) = helper {
                                                block_helpers.entry(current_tid).or_default().push(
                                                    (
                                                        registers[30],
                                                        BlockHelperResult::Copy {
                                                            block: address,
                                                            destination: None,
                                                        },
                                                    ),
                                                );
                                                registers[0] = address;
                                                registers[1] = receiver;
                                                registers[30] = BLOCK_HELPER_RETURN;
                                                pc = helper;
                                                continue;
                                            }
                                            address
                                        }
                                    }
                                }
                                b"retain" => {
                                    if let Some(count) = block_references.get_mut(&receiver) {
                                        *count = count
                                            .checked_add(1)
                                            .ok_or("Guest block reference count overflow.")?;
                                    }
                                    receiver
                                }
                                b"autorelease" => receiver,
                                b"release" => {
                                    if let Some(count) = block_references.get_mut(&receiver) {
                                        *count -= 1;
                                        if *count == 0 {
                                            block_references.remove(&receiver);
                                            let memory = |address| {
                                                guest_bytes_at(
                                                    address,
                                                    readable_regions(&text, &threads, &heap, &data),
                                                )
                                            };
                                            let bytes = memory(receiver)
                                                .ok_or("Unmapped guest heap block.")?;
                                            if u32_at(bytes, 8)? & BLOCK_HAS_COPY_DISPOSE != 0 {
                                                let descriptor = memory(u64_at(bytes, 24)?)
                                                    .ok_or("Unmapped guest block descriptor.")?;
                                                let helper = u64_at(descriptor, 24)?;
                                                block_helpers
                                                    .entry(current_tid)
                                                    .or_default()
                                                    .push((
                                                        registers[30],
                                                        BlockHelperResult::Dispose(receiver),
                                                    ));
                                                registers[0] = receiver;
                                                registers[30] = BLOCK_HELPER_RETURN;
                                                pc = helper;
                                                continue;
                                            }
                                            heap.free(receiver)?;
                                        }
                                    }
                                    0
                                }
                                b"class" => {
                                    SyntheticClass::NsObject.address(GUEST_SYNTHETIC_CLASS_BASE)
                                }
                                b"isKindOfClass:" => u64::from(
                                    SyntheticClass::from_address(
                                        registers[2],
                                        GUEST_SYNTHETIC_CLASS_BASE,
                                    ) == Some(SyntheticClass::NsObject),
                                ),
                                b"isEqual:" => u64::from(receiver == registers[2]),
                                b"hash" => receiver,
                                _ => {
                                    return Err(format!(
                                        "Unimplemented Objective-C block selector -[NSBlock {}].",
                                        String::from_utf8_lossy(&selector)
                                    ));
                                }
                            }
                        } else {
                            let (class, _) = objects.live.get(&receiver).ok_or_else(|| {
                                format!(
                                    "Objective-C receiver {receiver:#x} is not a live guest instance (selector {}, caller {:#x}).",
                                    String::from_utf8_lossy(&selector),
                                    registers[30]
                                )
                            })?;
                            let memory = |address| {
                                guest_bytes_at(
                                    address,
                                    readable_regions(&text, &threads, &heap, &data),
                                )
                            };
                            let mut current = *class;
                            let mut method = None;
                            let mut synthetic_super = None;
                            let mut is_kind = false;
                            for _ in 0..256 {
                                is_kind |= current == registers[2];
                                let record = classes
                                    .get(&current)
                                    .ok_or("Objective-C class is not registered.")?;
                                if let Some((_, address)) =
                                    guest_class_method(record, &selector, memory)?
                                {
                                    method = Some(address);
                                    break;
                                }
                                let slot = current
                                    .checked_add(8)
                                    .ok_or("Objective-C superclass address overflow.")?;
                                if let Some(symbol) = pointer_imports.get(&slot) {
                                    if let Some(synth) = SyntheticClass::from_symbol(symbol) {
                                        synthetic_super = Some(synth);
                                        break;
                                    }
                                    if let Some(parent) =
                                        bound_export(slot, symbol, &binding_libraries, &libraries)?
                                    {
                                        current = parent;
                                        continue;
                                    }
                                    break;
                                }
                                let Some(parent) = parent_class(current)? else {
                                    break;
                                };
                                current = parent;
                            }
                            if method.is_none() {
                                let mut synth_cur = synthetic_super;
                                while let Some(sc) = synth_cur {
                                    is_kind |= sc.address(GUEST_SYNTHETIC_CLASS_BASE) == registers[2];
                                    if let Some((inst_lists, _)) = synthetic_categories.get(&sc) {
                                        for &list in inst_lists.iter().rev() {
                                            if let Some((_, addr)) =
                                                find_method_in_list(list, &selector, &memory)?
                                            {
                                                method = Some(addr);
                                                break;
                                            }
                                        }
                                    }
                                    if method.is_some() {
                                        break;
                                    }
                                    synth_cur = sc.superclass();
                                }
                            }
                            if let Some(entry) = method {
                                pc = entry;
                                continue;
                            }
                            match selector.as_slice() {
                                b"class" => *class,
                                b"isKindOfClass:" => u64::from(is_kind),
                                b"isMemberOfClass:" => u64::from(*class == registers[2]),
                                b"view" | b"viewIfLoaded"
                                    if root_view_controller == Some(receiver) =>
                                {
                                    root_controller_view
                                }
                                b"isViewLoaded" if root_view_controller == Some(receiver) => {
                                    u64::from(root_controller_view != 0)
                                }
                                b"isBeingPresented" | b"isMovingToParentViewController"
                                    if root_view_controller == Some(receiver) =>
                                {
                                    0
                                }
                                b"setView:" if root_view_controller == Some(receiver) => {
                                    let view = registers[2];
                                    if view != root_controller_view {
                                        if let Some((_, count)) = objects.live.get_mut(&view) {
                                            *count = count.checked_add(1).ok_or(
                                                "Guest Objective-C reference count overflow.",
                                            )?;
                                        } else if view != 0 && !foundation.retain(view) {
                                            return Err(format!(
                                                "UIViewController setView: received an unknown view at {view:#x}."
                                            ));
                                        }
                                        if root_controller_view != 0 {
                                            release_managed_reference(
                                                root_controller_view,
                                                &mut view_hierarchy,
                                                &mut guest_views,
                                                &mut objects,
                                                &mut foundation,
                                                &mut heap,
                                            )?;
                                        }
                                        root_controller_view = view;
                                        if objects.live.contains_key(&view) {
                                            guest_views
                                                .entry(view)
                                                .or_default()
                                                .set_frame(screen_rect);
                                        } else if let Some(SyntheticObjectKind::View {
                                            frame,
                                            bounds,
                                            ..
                                        }) = foundation
                                            .objects
                                            .get_mut(&view)
                                            .map(|object| &mut object.kind)
                                        {
                                            *frame = screen_rect;
                                            bounds[2..].copy_from_slice(&screen_rect[2..]);
                                        }
                                    }
                                    0
                                }
                                b"restorationIdentifier" => 0,
                                b"addSubview:" => {
                                    retain_subview(
                                        receiver,
                                        registers[2],
                                        &mut view_hierarchy,
                                        &mut objects,
                                        &mut foundation,
                                    )?;
                                    0
                                }
                                b"addGestureRecognizer:"
                                | b"removeGestureRecognizer:"
                                | b"addInteraction:"
                                | b"removeInteraction:"
                                | b"setNeedsFocusUpdate"
                                | b"setNeedsUpdateOfSupportedInterfaceOrientations"
                                | b"setNeedsStatusBarAppearanceUpdate"
                                | b"setNeedsUpdateOfHomeIndicatorAutoHidden" => 0,
                                b"traitCollection" => foundation.singleton(
                                    |s| &mut s.trait_collection,
                                    SyntheticObjectKind::TraitCollection,
                                )?,
                                b"safeAreaInsets" => {
                                    return_rect(&mut vectors, [0; 4]);
                                    0
                                }
                                b"window" => foundation.singleton(
                                    |s| &mut s.key_window,
                                    SyntheticObjectKind::Window,
                                )?,
                                b"superview" => {
                                    view_hierarchy.parents.get(&receiver).copied().unwrap_or(0)
                                }
                                b"removeFromSuperview" => {
                                    if view_hierarchy.detach(receiver) {
                                        release_managed_reference(
                                            receiver,
                                            &mut view_hierarchy,
                                            &mut guest_views,
                                            &mut objects,
                                            &mut foundation,
                                            &mut heap,
                                        )?;
                                    }
                                    0
                                }
                                b"init" => receiver,
                                b"layer" => {
                                    let view = guest_views.entry(receiver).or_default();
                                    if let Some(layer) = view.layer {
                                        layer
                                    } else {
                                        let layer =
                                            foundation.alloc(SyntheticObjectKind::Layer, false)?;
                                        view.layer = Some(layer);
                                        layer
                                    }
                                }
                                b"frame" | b"bounds" => {
                                    let view = guest_views.entry(receiver).or_default();
                                    let rect = if selector == b"frame" {
                                        view.frame
                                    } else {
                                        view.bounds
                                    };
                                    return_rect(&mut vectors, rect);
                                    0
                                }
                                b"setFrame:" | b"setBounds:" => {
                                    let view = guest_views.entry(receiver).or_default();
                                    let rect = read_rect(&vectors);
                                    if selector == b"setFrame:" {
                                        view.set_frame(rect);
                                    } else {
                                        view.bounds = rect;
                                    }
                                    0
                                }
                                b"autoresizingMask" => {
                                    guest_views.entry(receiver).or_default().autoresizing_mask
                                }
                                b"setAutoresizingMask:" => {
                                    guest_views.entry(receiver).or_default().autoresizing_mask =
                                        registers[2];
                                    0
                                }
                                b"isMultipleTouchEnabled" => u64::from(
                                    guest_views
                                        .get(&receiver)
                                        .is_some_and(|view| view.multiple_touch),
                                ),
                                b"setMultipleTouchEnabled:" => {
                                    guest_views.entry(receiver).or_default().multiple_touch =
                                        registers[2] & 0xff != 0;
                                    0
                                }
                                b"setOpaque:"
                                | b"setBackgroundColor:"
                                | b"setContentScaleFactor:"
                                | b"setAccessibilityElements:"
                                | b"setAccessibilityLabel:"
                                | b"setAccessibilityValue:"
                                | b"setAccessibilityHint:"
                                | b"setAccessibilityTraits:"
                                | b"setAccessibilityFrame:"
                                | b"setAccessibilityFrameInContainerSpace:"
                                | b"setIsAccessibilityElement:"
                                | b"setAccessibilityElementsHidden:"
                                | b"setAccessibilityViewIsModal:"
                                | b"setAccessibilityIdentifier:"
                                | b"setAccessibilityCustomActions:"
                                | b"setAccessibilityLanguage:"
                                | b"setAccessibilityAttributedLabel:"
                                | b"setAccessibilityAttributedValue:"
                                | b"setAccessibilityAttributedHint:"
                                | b"accessibilityElements"
                                | b"accessibilityLabel"
                                | b"accessibilityValue"
                                | b"accessibilityHint"
                                | b"accessibilityTraits"
                                | b"isAccessibilityElement"
                                | b"accessibilityElementsHidden"
                                | b"accessibilityViewIsModal"
                                | b"accessibilityIdentifier"
                                | b"accessibilityCustomActions"
                                | b"accessibilityLanguage"
                                | b"setNeedsLayout"
                                | b"layoutIfNeeded"
                                | b"setNeedsDisplay"
                                | b"setNeedsDisplayInRect:"
                                | b"setClipsToBounds:"
                                | b"clipsToBounds"
                                | b"setUserInteractionEnabled:"
                                | b"setHidden:"
                                | b"isHidden"
                                | b"setAlpha:"
                                | b"setSemanticContentAttribute:"
                                | b"semanticContentAttribute"
                                | b"setTranslatesAutoresizingMaskIntoConstraints:" => 0,
                                b"accessibilityFrame"
                                | b"accessibilityFrameInContainerSpace" => {
                                    return_rect(&mut vectors, [0; 4]);
                                    0
                                }
                                b"initWithAccessibilityContainer:" => {
                                    guest_views
                                        .entry(receiver)
                                        .or_default()
                                        .accessibility_container = registers[2];
                                    receiver
                                }
                                b"setAccessibilityContainer:" => {
                                    guest_views
                                        .entry(receiver)
                                        .or_default()
                                        .accessibility_container = registers[2];
                                    0
                                }
                                b"accessibilityContainer" => guest_views
                                    .get(&receiver)
                                    .map_or(0, |v| v.accessibility_container),
                                b"subviews" => {
                                    let items = view_hierarchy
                                        .children
                                        .get(&receiver)
                                        .cloned()
                                        .unwrap_or_default();
                                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                                }
                                b"childViewControllers" => foundation
                                    .alloc(SyntheticObjectKind::Array { items: Vec::new() }, false)?,
                                b"viewIfLoaded" => {
                                    if Some(receiver) == root_view_controller {
                                        root_controller_view
                                    } else {
                                        0
                                    }
                                }
                                b"isViewLoaded" => u64::from(
                                    Some(receiver) == root_view_controller
                                        && root_controller_view != 0,
                                ),
                                b"canBecomeFirstResponder" | b"isUserInteractionEnabled" => 1,
                                b"becomeFirstResponder" => {
                                    first_responder = Some(receiver);
                                    1
                                }
                                b"resignFirstResponder" => {
                                    if first_responder == Some(receiver) {
                                        first_responder = None;
                                    }
                                    1
                                }
                                b"isFirstResponder" => u64::from(first_responder == Some(receiver)),
                                b"copy"
                                | b"copyWithZone:"
                                | b"mutableCopy"
                                | b"mutableCopyWithZone:"
                                | b"self"
                                | b"retain"
                                | b"autorelease"
                                | b"hash" => receiver,
                                b"isEqual:" => u64::from(receiver == registers[2]),
                                b"description" | b"debugDescription" => intern_nsstring(
                                    b"<guest-object>",
                                    &mut object_strings,
                                    &mut data,
                                )?,
                                _ => 0,
                            }
                        }
                    }
                }
                "_$s10ObjectiveC22_convertBoolToObjCBoolyAA0eF0VSbF"
                | "_$s10ObjectiveC22_convertObjCBoolToBoolySbAA0cD0VF" => {
                    u64::from((registers[0] & 0xff) != 0)
                }
                "_$sSS10FoundationE36_unconditionallyBridgeFromObjectiveCySSSo8NSStringCSgFZ" => {
                    let object = registers[0];
                    let words = if object == 0 {
                        [0, 0xe000_0000_0000_0000] // Canonical empty Swift String.
                    } else {
                        let name = object_strings.get(&object).ok_or_else(|| {
                            format!("Cannot bridge unknown NSString at {object:#x}.")
                        })?;
                        simulator_strings::immortal_string(name, object)
                    };
                    registers[1] = words[1];
                    words[0]
                }
                "_$s5UIKit17UIApplicationMainys5Int32VAD_SpySpys4Int8VGGSgSSSgAJtF" => {
                    let (address, length) = simulator_strings::utf8_location([registers[4], registers[5]])
                        .ok_or("Unsupported Swift delegate class name representation in UIApplicationMain.")?;
                    let label =
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| bytes.get(..length))
                            .ok_or("Invalid UIApplicationMain delegate class name.")?;
                    if delegate_started {
                        return Err("Recursive UIApplicationMain call.".into());
                    }
                    let (&class_address, class) = classes
                        .iter()
                        .find(|(_, class)| {
                            simulator_strings::display_class_name(&class.name) == label
                        })
                        .ok_or_else(|| {
                            format!(
                                "UIApplicationMain delegate {} is not registered.",
                                String::from_utf8_lossy(label)
                            )
                        })?;
                    let memory = |address| {
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                    };
                    let (selector, method) = guest_class_method(class, b"init", memory)?
                        .ok_or("UIApplicationMain delegate has no guest initializer.")?;
                    let allocation =
                        objects.allocate(class_address, &classes, memory, parent_class)?;
                    registers[0] = allocation.address;
                    data.push(allocation);
                    delegate_started = true;
                    registers[1] = selector;
                    registers[30] = DELEGATE_INIT_RETURN;
                    pc = method;
                    continue;
                }
                "_objc_msgSendSuper2" => {
                    let memory = |address| {
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                    };
                    let descriptor =
                        memory(registers[0]).ok_or("Unmapped Objective-C super descriptor.")?;
                    let receiver = u64_at(descriptor, 0)?;
                    let mut class = u64_at(descriptor, 8)?;
                    let selector = guest_string(registers[1])?;
                    let super_symbol = class
                        .checked_add(8)
                        .and_then(|slot| pointer_imports.get(&slot));
                    if super_symbol
                        .is_some_and(|symbol| SyntheticClass::from_symbol(symbol).is_some())
                    {
                        if !objects.live.contains_key(&receiver) {
                            return Err(
                                "Objective-C superclass initialization requires a live guest object."
                                    .into(),
                            );
                        }
                        if selector == b"init" || selector.starts_with(b"initWith") {
                            if selector == b"initWithFrame:"
                                && super_symbol.is_some_and(|s| {
                                    matches!(
                                        s.as_str(),
                                        "_OBJC_CLASS_$_UIView" | "_OBJC_CLASS_$_UIScrollView"
                                    )
                                })
                            {
                                guest_views
                                    .entry(receiver)
                                    .or_default()
                                    .set_frame(read_rect(&vectors));
                            } else if selector == b"initWithAccessibilityContainer:" {
                                guest_views
                                    .entry(receiver)
                                    .or_default()
                                    .accessibility_container = registers[2];
                            }
                            registers[0] = receiver;
                            pc = registers[30];
                            continue;
                        }
                        if selector == b"accessibilityContainer" {
                            registers[0] = guest_views
                                .get(&receiver)
                                .map_or(0, |v| v.accessibility_container);
                            pc = registers[30];
                            continue;
                        }
                        if selector == b"setAccessibilityContainer:" {
                            guest_views
                                .entry(receiver)
                                .or_default()
                                .accessibility_container = registers[2];
                            registers[0] = 0;
                            pc = registers[30];
                            continue;
                        }
                        if selector == b"becomeFirstResponder" {
                            first_responder = Some(receiver);
                            registers[0] = 1;
                            pc = registers[30];
                            continue;
                        }
                        if selector == b"resignFirstResponder" {
                            if first_responder == Some(receiver) {
                                first_responder = None;
                            }
                            registers[0] = 1;
                            pc = registers[30];
                            continue;
                        }
                        if selector == b"isFirstResponder" {
                            registers[0] = u64::from(first_responder == Some(receiver));
                            pc = registers[30];
                            continue;
                        }
                        if selector == b"canBecomeFirstResponder" {
                            registers[0] = 1;
                            pc = registers[30];
                            continue;
                        }
                        registers[0] = 0;
                        pc = registers[30];
                        continue;
                    }
                    let mut method = None;
                    for _ in 0..256 {
                        let slot = class
                            .checked_add(8)
                            .ok_or("Objective-C superclass address overflow.")?;
                        let Some(parent) = parent_class(class)? else {
                            if let Some(symbol) = pointer_imports.get(&slot) {
                                return Err(format!(
                                    "Unresolved Objective-C superclass {symbol} for selector {}.",
                                    String::from_utf8_lossy(selector)
                                ));
                            }
                            break;
                        };
                        class = parent;
                        if class == 0 {
                            break;
                        }
                        let superclass = classes
                            .get(&class)
                            .ok_or("Objective-C superclass is not registered.")?;
                        if let Some((_, entry)) = guest_class_method(superclass, selector, memory)?
                        {
                            method = Some(entry);
                            break;
                        }
                    }
                    let entry = method.ok_or_else(|| {
                        format!(
                            "No guest superclass method for selector {}.",
                            String::from_utf8_lossy(selector)
                        )
                    })?;
                    registers[0] = receiver;
                    pc = entry;
                    continue;
                }
                "_objc_opt_self" => {
                    let value = registers[0];
                    if value != 0 && !classes.contains_key(&value) {
                        return Err(format!(
                            "Unknown Objective-C class or object at {value:#x}."
                        ));
                    }
                    // Known class objects have identity semantics for this lookup.
                    value
                }
                "_swift_getObjCClassMetadata" | "_swift_getObjectType" => {
                    let value = registers[0];
                    let class = if name == "_swift_getObjectType" {
                        if value == 0 {
                            return Err("swift_getObjectType received a null object.".into());
                        }
                        if let Some(object) = foundation.objects.get(&value) {
                            object.kind.class().address(GUEST_SYNTHETIC_CLASS_BASE)
                        } else {
                            guest_bytes_at(value, readable_regions(&text, &threads, &heap, &data))
                                .and_then(|bytes| u64_at(bytes, 0).ok())
                                .ok_or_else(|| format!("Unmapped Swift object at {value:#x}."))?
                        }
                    } else {
                        value
                    };
                    if class == 0 {
                        0
                    } else {
                        let swift = if SyntheticClass::from_address(
                            class,
                            GUEST_SYNTHETIC_CLASS_BASE,
                        )
                        .is_some()
                        {
                            false
                        } else {
                            if !classes.contains_key(&class) {
                                return Err(format!(
                                    "Unknown Objective-C class at {class:#x} for Swift metadata lookup."
                                ));
                            }
                            let bytes = guest_bytes_at(
                                class,
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .ok_or("Unmapped Objective-C class for Swift metadata lookup.")?;
                            objc_class_is_swift(bytes)?
                        };
                        if swift {
                            class
                        } else if let Some(&wrapper) = objc_class_wrappers.get(&class) {
                            wrapper
                        } else {
                            let wrapper = heap.alloc(16, 16, true)?;
                            let offset = (wrapper - heap.base()) as usize;
                            let record = &mut heap.bytes_mut()[offset..offset + 16];
                            record[..8].copy_from_slice(
                                &SWIFT_METADATA_KIND_OBJC_CLASS_WRAPPER.to_le_bytes(),
                            );
                            record[8..].copy_from_slice(&class.to_le_bytes());
                            objc_class_wrappers.insert(class, wrapper);
                            wrapper
                        }
                    }
                }
                "_swift_getObjCClassFromMetadata" => {
                    let value = registers[0];
                    if let Some((&class, _)) = objc_class_wrappers
                        .iter()
                        .find(|(_, wrapper)| **wrapper == value)
                    {
                        class
                    } else if classes.contains_key(&value)
                        || SyntheticClass::from_address(value, GUEST_SYNTHETIC_CLASS_BASE).is_some()
                    {
                        value
                    } else {
                        return Err(format!(
                            "Swift metadata at {value:#x} has no registered Objective-C class."
                        ));
                    }
                }
                "_objc_lookUpClass" | "_objc_getClass" => {
                    let name = guest_string(registers[0])?;
                    classes
                        .iter()
                        .find_map(|(&address, class)| (class.name == name).then_some(address))
                        .unwrap_or(0)
                }
                "_class_getName" => {
                    let value = registers[0];
                    classes
                        .get(&value)
                        .map(|class| class.name_address)
                        .ok_or_else(|| format!("Unknown Objective-C class at {value:#x}."))?
                }
                "_dispatch_once_f" => {
                    let predicate = registers[0];
                    let context = registers[1];
                    let func = registers[2];
                    let current =
                        guest_bytes_at(predicate, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .ok_or_else(|| {
                                format!("Unmapped dispatch_once_f predicate at {predicate:#x}.")
                            })?;
                    if current != u64::MAX {
                        writable_slice(predicate, 8, &mut threads, &mut heap, &mut data)
                            .ok_or_else(|| {
                                format!("Unwritable dispatch_once_f predicate at {predicate:#x}.")
                            })?
                            .copy_from_slice(&u64::MAX.to_le_bytes());
                        registers[0] = context;
                        pc = func;
                        continue;
                    }
                    0
                }
                "_dispatch_once" => {
                    let predicate = registers[0];
                    let block = registers[1];
                    let current =
                        guest_bytes_at(predicate, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| u64_at(bytes, 0).ok())
                            .ok_or_else(|| {
                                format!("Unmapped dispatch_once predicate at {predicate:#x}.")
                            })?;
                    if current != u64::MAX {
                        let invoke = guest_bytes_at(
                            block.wrapping_add(16),
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|bytes| u64_at(bytes, 0).ok())
                        .ok_or_else(|| {
                            format!("Unmapped dispatch_once block invoke at {block:#x}.")
                        })?;
                        writable_slice(predicate, 8, &mut threads, &mut heap, &mut data)
                            .ok_or_else(|| {
                                format!("Unwritable dispatch_once predicate at {predicate:#x}.")
                            })?
                            .copy_from_slice(&u64::MAX.to_le_bytes());
                        registers[0] = block;
                        pc = invoke;
                        continue;
                    }
                    0
                }
                "_pthread_once" => {
                    let once_control = registers[0];
                    let init_routine = registers[1];
                    let current = guest_bytes_at(
                        once_control,
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|bytes| u64_at(bytes, 0).ok())
                    .ok_or_else(|| {
                        format!("Unmapped pthread_once control at {once_control:#x}.")
                    })?;
                    if current != 0x30b1_bcba {
                        writable_slice(once_control, 8, &mut threads, &mut heap, &mut data)
                            .ok_or_else(|| {
                                format!("Unwritable pthread_once control at {once_control:#x}.")
                            })?
                            .copy_from_slice(&0x30b1_bcba_u64.to_le_bytes());
                        pc = init_routine;
                        continue;
                    }
                    0
                }
                "__tlv_atexit" | "___cxa_atexit" | "_atexit" => 0,
                "_CFLocaleCopyCurrent" => foundation.singleton(
                    |s| &mut s.current_locale,
                    SyntheticObjectKind::Locale {
                        identifier: DEFAULT_LOCALE.to_vec(),
                    },
                )?,
                "_CFLocaleCopyPreferredLanguages" => {
                    let language =
                        intern_nsstring(DEFAULT_LANGUAGE, &mut object_strings, &mut data)?;
                    foundation.alloc(
                        SyntheticObjectKind::Array {
                            items: vec![language],
                        },
                        false,
                    )?
                }
                "_CFLocaleGetIdentifier" => {
                    let Some(SyntheticObjectKind::Locale { identifier }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                    else {
                        return Err("CFLocaleGetIdentifier requires a guest locale.".into());
                    };
                    intern_nsstring(identifier, &mut object_strings, &mut data)?
                }
                "_CFRunLoopGetCurrent" | "_CFRunLoopGetMain" => {
                    let tid = if name == "_CFRunLoopGetMain" {
                        0
                    } else {
                        current_tid
                    };
                    if let Some(rl) = threads[tid].run_loop {
                        rl
                    } else {
                        let rl = foundation.alloc(SyntheticObjectKind::RunLoop, true)?;
                        threads[tid].run_loop = Some(rl);
                        sync.run_loops.insert(rl, RunLoopRecord::new());
                        rl
                    }
                }
                "_CFRunLoopTimerCreate" => {
                    // ARM64 ABI: x0=allocator, d0=fireDate, d1=interval, x1=flags, x2=order, x3=callout, x4=context.
                    let callout = registers[3];
                    let ctx_ptr = registers[4];
                    let info = if ctx_ptr != 0 {
                        guest_bytes_at(
                            ctx_ptr.wrapping_add(8),
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| u64_at(b, 0).ok())
                        .unwrap_or(0)
                    } else {
                        0
                    };
                    let fire_date = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let interval = f64::from_le_bytes(vectors[1][..8].try_into().unwrap());
                    foundation.alloc(
                        SyntheticObjectKind::RunLoopTimer {
                            callout,
                            info,
                            target_selector: None,
                            deadline: duration_ns(fire_date - CF_CLOCK_EPOCH),
                            interval: (interval > 0.0)
                                .then(|| duration_ns(interval).unwrap_or(u64::MAX).max(1)),
                            valid: true,
                        },
                        false,
                    )?
                }
                "_CFRunLoopAddTimer" => {
                    let rl = registers[0];
                    let timer = registers[1];
                    if matches!(
                        foundation.objects.get(&timer).map(|object| &object.kind),
                        Some(SyntheticObjectKind::RunLoopTimer { valid: true, .. })
                    ) && !sync.timer_run_loop.contains_key(&timer)
                    {
                        foundation.retain(timer);
                        sync.timer_run_loop.insert(timer, rl);
                        sync.run_loops
                            .entry(rl)
                            .or_insert_with(RunLoopRecord::new)
                            .timers
                            .push(timer);
                    }
                    0
                }
                "_CFRunLoopRemoveTimer" | "_CFRunLoopTimerInvalidate" => {
                    let invalidate = name == "_CFRunLoopTimerInvalidate";
                    let timer = if invalidate {
                        registers[0]
                    } else {
                        registers[1]
                    };
                    if invalidate
                        && let Some(SyntheticObjectKind::RunLoopTimer { valid, .. }) = foundation
                            .objects
                            .get_mut(&timer)
                            .map(|object| &mut object.kind)
                    {
                        *valid = false;
                    }
                    if let Some(&rl) = sync.timer_run_loop.get(&timer)
                        && (invalidate || registers[0] == rl)
                    {
                        sync.timer_run_loop.remove(&timer);
                        if let Some(record) = sync.run_loops.get_mut(&rl) {
                            record.timers.retain(|&entry| entry != timer);
                        }
                        release_foundation_object(timer, &mut foundation, &mut heap)?;
                    }
                    0
                }
                "_CFRunLoopTimerSetNextFireDate" => {
                    let date = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let new_deadline = if date.is_finite() && date <= CF_CLOCK_EPOCH + 1_000_000_000.0
                    {
                        duration_ns(date - CF_CLOCK_EPOCH)
                    } else {
                        None
                    };
                    if let Some(SyntheticObjectKind::RunLoopTimer {
                        deadline,
                        valid: true,
                        ..
                    }) = foundation
                        .objects
                        .get_mut(&registers[0])
                        .map(|object| &mut object.kind)
                    {
                        *deadline = new_deadline;
                        if let Some(&rl) = sync.timer_run_loop.get(&registers[0]) {
                            for thread in &mut threads {
                                if let ThreadState::BlockedOnRunLoop { run_loop, .. } = thread.state
                                    && run_loop == rl
                                {
                                    thread.run_loop_deadline = None;
                                }
                            }
                            if new_deadline.is_some_and(|d| d <= guest_time_ns) {
                                sync.wake_run_loop(rl, false, &mut threads);
                            }
                        }
                    }
                    0
                }
                "_CFRunLoopWakeUp" => {
                    sync.wake_run_loop(registers[0], false, &mut threads);
                    0
                }
                "_CFRunLoopStop" => {
                    sync.wake_run_loop(registers[0], true, &mut threads);
                    0
                }
                "_CFRunLoopRunInMode" => {
                    let seconds = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let rl = if let Some(rl) = threads[current_tid].run_loop {
                        rl
                    } else {
                        let rl = foundation.alloc(SyntheticObjectKind::RunLoop, true)?;
                        threads[current_tid].run_loop = Some(rl);
                        sync.run_loops.insert(rl, RunLoopRecord::new());
                        rl
                    };
                    let next_timer = next_run_loop_timer(&sync, &foundation, rl);
                    let timeout = threads[current_tid].run_loop_deadline.take();
                    let rec = sync.run_loops.entry(rl).or_insert_with(RunLoopRecord::new);
                    if rec.stopped {
                        rec.stopped = false;
                        2 // kCFRunLoopRunStopped
                    } else if let Some((fire_date, timer)) = next_timer
                        && fire_date <= guest_time_ns
                        && timeout.is_none_or(|limit| fire_date <= limit)
                    {
                        let Some(SyntheticObjectKind::RunLoopTimer { callout, info, target_selector, deadline, interval, valid }) =
                            foundation.objects.get_mut(&timer).map(|object| &mut object.kind)
                        else { unreachable!(); };
                        if let Some(interval) = *interval {
                            let remainder = (guest_time_ns - fire_date) % interval;
                            *deadline = guest_time_ns.checked_add(interval - remainder);
                        } else {
                            *valid = false;
                            *deadline = None;
                        }
                        cxx_frames.push((4, Vec::new(), registers[30]));
                        if let Some((target, selector)) = *target_selector {
                            registers[0] = target;
                            registers[1] = selector;
                            registers[2] = timer;
                        } else {
                            registers[0] = timer;
                            registers[1] = *info;
                        }
                        registers[30] = HOST_CONTINUATION_RETURN;
                        pc = *callout;
                        continue;
                    } else if timeout.is_some_and(|deadline| deadline <= guest_time_ns) {
                        3 // kCFRunLoopRunTimedOut
                    } else if rec.pending_wake {
                        rec.pending_wake = false;
                        4 // kCFRunLoopRunHandledSource
                    } else if seconds > 0.0 && let Some((&display, object)) = foundation.objects.iter_mut().find(|(_, object)| {
                        matches!(object.kind, SyntheticObjectKind::DisplayLink { run_loop: Some(handle), paused: false, invalidated: false, .. } if handle == rl)
                    }) {
                        let SyntheticObjectKind::DisplayLink { target, selector, preferred_fps, timestamp_ns, .. } = &mut object.kind
                            else { unreachable!() };
                        let (target, selector) = (*target, *selector);
                        let fps = if *preferred_fps == 0 { SCREEN_FPS } else { *preferred_fps };
                        guest_time_ns = guest_time_ns.saturating_add(1_000_000_000 / fps.max(1));
                        *timestamp_ns = guest_time_ns;
                        // Re-enter the ordinary Objective-C dispatcher with a guest callback.
                        let dispatch = imports.iter().find_map(|(&address, name)| (name == "_objc_msgSend").then_some(address))
                            .ok_or("CADisplayLink callback cannot find Objective-C dispatch.")?;
                        cxx_frames.push((4, Vec::new(), registers[30]));
                        registers[0] = target;
                        registers[1] = selector;
                        registers[2] = display;
                        registers[30] = HOST_CONTINUATION_RETURN;
                        pc = dispatch;
                        continue;
                    } else if seconds <= 0.0 {
                        3 // kCFRunLoopRunTimedOut
                    } else {
                        threads[current_tid].run_loop_deadline = timeout.or_else(|| {
                            duration_ns(seconds).and_then(|duration| guest_time_ns.checked_add(duration))
                        });
                        threads[current_tid].state = ThreadState::BlockedOnRunLoop {
                            run_loop: rl,
                            return_pc: registers[30],
                        };
                        yield_to_next_thread!();
                        continue;
                    }
                }
                "_CACurrentMediaTime" => {
                    let secs = guest_time_ns as f64 * 1e-9;
                    vectors[0] = [0; 16];
                    vectors[0][..8].copy_from_slice(&secs.to_le_bytes());
                    0
                }
                "_CAFrameRateRangeMake" => 0,
                "_CFAbsoluteTimeGetCurrent" => {
                    let secs = CF_CLOCK_EPOCH + (guest_time_ns as f64) * 1e-9;
                    vectors[0] = [0; 16];
                    vectors[0][..8].copy_from_slice(&secs.to_le_bytes());
                    0
                }
                "_mach_timebase_info" => {
                    let slot = writable_slice(registers[0], 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!(
                                "mach_timebase_info writes outside writable memory at {:#x}.",
                                registers[0]
                            )
                        })?;
                    slot[0..4].copy_from_slice(&1_u32.to_le_bytes());
                    slot[4..8].copy_from_slice(&1_u32.to_le_bytes());
                    0
                }
                "_mach_absolute_time" => {
                    guest_time_ns = guest_time_ns.saturating_add(10);
                    guest_time_ns
                }
                "_CFArrayCreate" => {
                    let count = usize::try_from(registers[2])
                        .ok()
                        .filter(|count| *count <= 4096)
                        .ok_or("CFArray length exceeds the simulator budget.")?;
                    let mut items = Vec::new();
                    if count != 0 {
                        let bytes = guest_bytes_at(
                            registers[1],
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|bytes| bytes.get(..count * 8))
                        .ok_or("CFArray item pointers are outside guest memory.")?;
                        items.extend(
                            bytes
                                .as_chunks::<8>()
                                .0
                                .iter()
                                .map(|word| u64::from_le_bytes(*word)),
                        );
                    }
                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                }
                "_CFArrayGetCount" | "_CFArrayGetValueAtIndex" | "_CFArrayApplyFunction" => {
                    let Some(SyntheticObjectKind::Array { items }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                    else {
                        return Err("Invalid CFArray handle.".into());
                    };
                    match name.as_str() {
                        "_CFArrayGetCount" => items.len() as u64,
                        "_CFArrayGetValueAtIndex" => *items
                            .get(registers[1] as usize)
                            .ok_or("CFArray index is out of bounds.")?,
                        _ => {
                            let offset = usize::try_from(registers[1])
                                .map_err(|_| "CFArray range offset overflow.")?;
                            let count = usize::try_from(registers[2])
                                .map_err(|_| "CFArray range length overflow.")?;
                            let end = offset.checked_add(count).ok_or("CFArray range overflow.")?;
                            let selected = items
                                .get(offset..end)
                                .ok_or("CFArray range is out of bounds.")?;
                            if let Some((&first, rest)) = selected.split_first() {
                                let callback = registers[3];
                                let context = registers[4];
                                let frames = array_callbacks.entry(current_tid).or_default();
                                if callback == 0 || frames.len() >= 64 {
                                    return Err(
                                        "Invalid or excessively nested CFArray callback.".into()
                                    );
                                }
                                frames.push(CfArrayCallback {
                                    remaining: rest.iter().copied().collect(),
                                    callback,
                                    context,
                                    return_pc: registers[30],
                                });
                                registers[0] = first;
                                registers[1] = context;
                                registers[30] = CF_ARRAY_CALLBACK_RETURN;
                                pc = callback;
                                continue;
                            }
                            0
                        }
                    }
                }
                "_CFStringCompare" => {
                    let read = |object| {
                        read_nsstring(object, &object_strings, &pointer_imports, |address| {
                            guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                        })
                    };
                    let left = read(registers[0])?;
                    let right = read(registers[1])?;
                    let left = std::str::from_utf8(&left).map_err(|_| "Invalid CFString UTF-8.")?;
                    let right =
                        std::str::from_utf8(&right).map_err(|_| "Invalid CFString UTF-8.")?;
                    let ordering = match registers[2] {
                        0 => left.encode_utf16().cmp(right.encode_utf16()),
                        1 => left
                            .to_lowercase()
                            .encode_utf16()
                            .cmp(right.to_lowercase().encode_utf16()),
                        flags => {
                            return Err(format!(
                                "Unsupported CFString comparison flags {flags:#x}."
                            ));
                        }
                    };
                    match ordering {
                        std::cmp::Ordering::Less => u64::MAX,
                        std::cmp::Ordering::Equal => 0,
                        std::cmp::Ordering::Greater => 1,
                    }
                }
                "_CFSetCreateMutable" => foundation
                    .alloc(SyntheticObjectKind::MutableSet { items: Vec::new() }, false)?,
                "_CFSetGetCount" | "_CFSetAddValue" | "_CFSetGetValues" => {
                    let Some(SyntheticObjectKind::MutableSet { items }) = foundation
                        .objects
                        .get_mut(&registers[0])
                        .map(|object| &mut object.kind)
                    else {
                        return Err("Invalid CFSet handle.".into());
                    };
                    match name.as_str() {
                        "_CFSetGetCount" => items.len() as u64,
                        "_CFSetAddValue" => {
                            if !items.contains(&registers[1]) {
                                if items.len() >= 4096 {
                                    return Err("CFSet exceeds the simulator budget.".into());
                                }
                                items.push(registers[1]);
                            }
                            0
                        }
                        _ => {
                            if !items.is_empty() {
                                let target = writable_slice(
                                    registers[1],
                                    items.len() * 8,
                                    &mut threads,
                                    &mut heap,
                                    &mut data,
                                )
                                .ok_or("CFSet output is outside guest memory.")?;
                                for (word, value) in
                                    target.as_chunks_mut::<8>().0.iter_mut().zip(items.iter())
                                {
                                    *word = value.to_le_bytes();
                                }
                            }
                            0
                        }
                    }
                }
                "_CFEqual" => {
                    let memory = |address| {
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                    };
                    u64::from(cf_equal(
                        &foundation,
                        registers[0],
                        registers[1],
                        |address| read_nsstring(address, &object_strings, &pointer_imports, memory),
                    ))
                }
                "_CFNumberCreate" => {
                    let bytes = guest_bytes_at(
                        registers[2],
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .ok_or("Unmapped CFNumber value.")?;
                    let number = match registers[1] {
                        1 | 7 => SyntheticObjectKind::NumberInt(i64::from(
                            *bytes.first().ok_or("Truncated CFNumber value.")? as i8,
                        )),
                        2 | 8 => {
                            let bits = bytes
                                .first_chunk::<2>()
                                .ok_or("Truncated CFNumber value.")?;
                            SyntheticObjectKind::NumberInt(i64::from(i16::from_le_bytes(*bits)))
                        }
                        3 | 9 => {
                            SyntheticObjectKind::NumberInt(i64::from(u32_at(bytes, 0)? as i32))
                        }
                        4 | 10 | 11 | 14 | 15 => {
                            SyntheticObjectKind::NumberInt(u64_at(bytes, 0)? as i64)
                        }
                        5 | 12 => SyntheticObjectKind::NumberFloat(f64::from(f32::from_bits(
                            u32_at(bytes, 0)?,
                        ))),
                        6 | 13 | 16 => {
                            SyntheticObjectKind::NumberFloat(f64::from_bits(u64_at(bytes, 0)?))
                        }
                        ty => return Err(format!("Unsupported CFNumber type {ty}.")),
                    };
                    foundation.alloc(number, false)?
                }
                "_CFDictionaryCreateMutable" => {
                    let key_callbacks = registers[2];
                    let value_callbacks = registers[3];
                    if (key_callbacks != 0
                        && key_callbacks != synthetic_globals["_kCFTypeDictionaryKeyCallBacks"])
                        || (value_callbacks != 0
                            && value_callbacks
                                != synthetic_globals["_kCFTypeDictionaryValueCallBacks"])
                    {
                        return Err("Custom CFDictionary callbacks are unsupported.".into());
                    }
                    foundation.alloc(
                        SyntheticObjectKind::CfDictionary {
                            entries: Vec::new(),
                            retains_keys: key_callbacks != 0,
                            retains_values: value_callbacks != 0,
                        },
                        false,
                    )?
                }
                "_CFDictionaryAddValue"
                | "_CFDictionarySetValue"
                | "_CFDictionaryGetValue"
                | "_CFDictionaryGetValueIfPresent"
                | "_CFDictionaryGetCount" => {
                    let dictionary = registers[0];
                    let key = registers[1];
                    let arg = registers[2];
                    let Some(SyntheticObjectKind::CfDictionary {
                        entries,
                        retains_keys,
                        retains_values,
                    }) = foundation
                        .objects
                        .get(&dictionary)
                        .map(|object| &object.kind)
                    else {
                        return Err("Invalid CoreFoundation dictionary.".into());
                    };
                    if name == "_CFDictionaryGetCount" {
                        entries.len() as u64
                    } else {
                        let memory = |address| {
                            guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                        };
                        let matches_key = |candidate| {
                            candidate == key
                                || (*retains_keys
                                    && cf_equal(&foundation, candidate, key, |address| {
                                        read_nsstring(
                                            address,
                                            &object_strings,
                                            &pointer_imports,
                                            memory,
                                        )
                                    }))
                        };
                        let hit = entries
                            .iter()
                            .position(|&(candidate, _)| matches_key(candidate));
                        let old = hit.map(|index| entries[index].1);
                        match name.as_str() {
                            "_CFDictionaryGetValue" => old.unwrap_or(0),
                            "_CFDictionaryGetValueIfPresent" => {
                                if let Some(value) = old {
                                    if arg != 0 {
                                        writable_slice(arg, 8, &mut threads, &mut heap, &mut data)
                                            .ok_or(
                                                "Unwritable CFDictionaryGetValueIfPresent result.",
                                            )?
                                            .copy_from_slice(&value.to_le_bytes());
                                    }
                                    1
                                } else {
                                    0
                                }
                            }
                            "_CFDictionaryAddValue" if old.is_some() => 0,
                            _ => {
                                let retain_key = *retains_keys && hit.is_none();
                                let retain_value = *retains_values;
                                let Some(SyntheticObjectKind::CfDictionary { entries, .. }) =
                                    foundation
                                        .objects
                                        .get_mut(&dictionary)
                                        .map(|object| &mut object.kind)
                                else {
                                    unreachable!();
                                };
                                if let Some(index) = hit {
                                    entries[index].1 = arg;
                                } else {
                                    if entries.len() >= 4096 {
                                        return Err(
                                            "Guest CFDictionary entry budget exceeded.".into()
                                        );
                                    }
                                    entries.push((key, arg));
                                }
                                for owned in
                                    [retain_key.then_some(key), retain_value.then_some(arg)]
                                        .into_iter()
                                        .flatten()
                                {
                                    if let Some((_, count)) = objects.live.get_mut(&owned) {
                                        *count = count
                                            .checked_add(1)
                                            .ok_or("Guest Objective-C reference count overflow.")?;
                                    } else {
                                        foundation.retain(owned);
                                    }
                                }
                                if let Some(old) = old.filter(|_| retain_value) {
                                    release_managed_reference(
                                        old,
                                        &mut view_hierarchy,
                                        &mut guest_views,
                                        &mut objects,
                                        &mut foundation,
                                        &mut heap,
                                    )?;
                                }
                                0
                            }
                        }
                    }
                }
                "_CFAllocatorCreate" => {
                    foundation.alloc(SyntheticObjectKind::PlainObject, false)?
                }
                "_CFDataCreateWithBytesNoCopy" | "_CFDataCreate" => {
                    let src = registers[1];
                    let length = usize::try_from(registers[2])
                        .ok()
                        .filter(|&n| n <= 64 * 1024 * 1024)
                        .ok_or("CFData length exceeds budget.")?;
                    let address = if length == 0 {
                        0
                    } else {
                        let copied = guest_bytes_at(
                            src,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|bytes| bytes.get(..length))
                        .ok_or("CFData source bytes are unmapped.")?
                        .to_vec();
                        let dst = heap.alloc(length, 16, false)?;
                        writable_slice(dst, length, &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable CFData heap buffer.")?
                            .copy_from_slice(&copied);
                        dst
                    };
                    foundation.alloc(SyntheticObjectKind::Data { address, length }, false)?
                }
                "_CFDataGetBytePtr" => match foundation.objects.get(&registers[0]).map(|o| &o.kind) {
                    Some(SyntheticObjectKind::Data { address, .. }) => *address,
                    _ => 0,
                },
                "_CFDataGetLength" => match foundation.objects.get(&registers[0]).map(|o| &o.kind) {
                    Some(SyntheticObjectKind::Data { length, .. }) => *length as u64,
                    _ => 0,
                },
                "_CFDataGetBytes" => {
                    // CFDataGetBytes(CFDataRef theData, CFRange range {x1=loc, x2=len}, UInt8 *buffer x3)
                    let loc = usize::try_from(registers[1]).unwrap_or(0);
                    let len = usize::try_from(registers[2]).unwrap_or(0);
                    let dst_ptr = registers[3];
                    if len > 0
                        && dst_ptr != 0
                        && let Some(SyntheticObjectKind::Data { address, length }) =
                            foundation.objects.get(&registers[0]).map(|o| &o.kind).cloned()
                    {
                        let copy_len = length.saturating_sub(loc).min(len);
                        if copy_len > 0 {
                            let bytes = guest_bytes_at(
                                address + loc as u64,
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .and_then(|b| b.get(..copy_len))
                            .ok_or("Unmapped CFData bytes.")?
                            .to_vec();
                            writable_slice(dst_ptr, copy_len, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable CFDataGetBytes buffer.")?
                                .copy_from_slice(&bytes);
                        }
                    }
                    0
                }
                "_CFAutorelease" => registers[0],
                "_CFStringGetSystemEncoding" => 0x0800_0100, // kCFStringEncodingUTF8
                "_CFStringGetTypeID" => 7,
                "_CFArrayGetTypeID" => 19,
                "_CFDictionaryGetTypeID" => 18,
                "_CFNumberGetTypeID" => 22,
                "_CFStringGetLength" => {
                    if registers[0] == 0 {
                        0
                    } else {
                        let bytes = read_nsstring(
                            registers[0],
                            &object_strings,
                            &pointer_imports,
                            |addr| {
                                guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                            },
                        )?;
                        std::str::from_utf8(&bytes)
                            .map_or(bytes.len(), |s| s.encode_utf16().count()) as u64
                    }
                }
                "_CFStringGetMaximumSizeForEncoding" => registers[0].saturating_mul(4).saturating_add(1),
                "_CFStringGetCStringPtr" => {
                    if registers[0] == 0 {
                        0
                    } else {
                        let bytes = read_nsstring(
                            registers[0],
                            &object_strings,
                            &pointer_imports,
                            |addr| {
                                guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                            },
                        )?;
                        let s = intern_nsstring(&bytes, &mut object_strings, &mut data)?;
                        s + simulator_strings::UTF8_BIAS
                    }
                }
                "_CFStringGetCString" => {
                    let buf_ptr = registers[1];
                    let buf_size = usize::try_from(registers[2]).unwrap_or(0);
                    if registers[0] == 0 || buf_ptr == 0 || buf_size == 0 {
                        0
                    } else {
                        let bytes = read_nsstring(
                            registers[0],
                            &object_strings,
                            &pointer_imports,
                            |addr| {
                                guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                            },
                        )?;
                        if bytes.len() + 1 > buf_size {
                            0
                        } else {
                            let dst = writable_slice(
                                buf_ptr,
                                bytes.len() + 1,
                                &mut threads,
                                &mut heap,
                                &mut data,
                            )
                            .ok_or("Unwritable CFStringGetCString buffer.")?;
                            dst[..bytes.len()].copy_from_slice(&bytes);
                            dst[bytes.len()] = 0;
                            1
                        }
                    }
                }
                "_CFStringCreateWithCString" | "_CFStringCreateWithCStringNoCopy" => {
                    let bytes = if registers[1] == 0 {
                        Vec::new()
                    } else {
                        guest_string(registers[1])?.to_vec()
                    };
                    intern_nsstring(&bytes, &mut object_strings, &mut data)?
                }
                "_CFStringCreateWithBytes" => {
                    let ptr = registers[1];
                    let len = usize::try_from(registers[2]).unwrap_or(0).min(1_048_576);
                    let bytes = if len == 0 || ptr == 0 {
                        Vec::new()
                    } else {
                        guest_bytes_at(ptr, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| b.get(..len))
                            .ok_or("Unmapped CFStringCreateWithBytes source.")?
                            .to_vec()
                    };
                    intern_nsstring(&bytes, &mut object_strings, &mut data)?
                }
                "_CFStringGetBytes" => {
                    // CFStringGetBytes(str, range{x1,x2}, enc x3, lossByte x4, isExt x5, buf x6, maxBufLen x7, usedBufLen [sp])
                    let bytes = read_nsstring(
                        registers[0],
                        &object_strings,
                        &pointer_imports,
                        |addr| {
                            guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                        },
                    )?;
                    let loc = usize::try_from(registers[1]).unwrap_or(0).min(bytes.len());
                    let len = usize::try_from(registers[2])
                        .unwrap_or(0)
                        .min(bytes.len() - loc);
                    let buf_ptr = registers[6];
                    let max_buf = usize::try_from(registers[7]).unwrap_or(0);
                    let used_ptr = guest_bytes_at(
                        sp,
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|b| u64_at(b, 0).ok())
                    .unwrap_or(0);
                    let slice = &bytes[loc..loc + len];
                    let written = if buf_ptr != 0 {
                        let n = slice.len().min(max_buf);
                        if n > 0 {
                            writable_slice(buf_ptr, n, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable CFStringGetBytes buffer.")?
                                .copy_from_slice(&slice[..n]);
                        }
                        n
                    } else {
                        slice.len()
                    };
                    if used_ptr != 0
                        && let Some(slot) =
                            writable_slice(used_ptr, 8, &mut threads, &mut heap, &mut data)
                    {
                        slot.copy_from_slice(&(written as u64).to_le_bytes());
                    }
                    written as u64
                }
                "_CFArrayCreateMutable" => {
                    foundation.alloc(SyntheticObjectKind::Array { items: Vec::new() }, false)?
                }
                "_CFArrayAppendValue" => {
                    let val = registers[1];
                    if let Some(SyntheticObjectKind::Array { items }) = foundation
                        .objects
                        .get_mut(&registers[0])
                        .map(|o| &mut o.kind)
                    {
                        items.push(val);
                    }
                    0
                }
                "_CFNumberIsFloatType" => u64::from(matches!(
                    foundation.objects.get(&registers[0]).map(|o| &o.kind),
                    Some(SyntheticObjectKind::NumberFloat(_))
                )),
                "_CFNumberGetType" => match foundation.objects.get(&registers[0]).map(|o| &o.kind) {
                    Some(SyntheticObjectKind::NumberFloat(_)) => 6, // kCFNumberFloat64Type
                    _ => 4,                                         // kCFNumberSInt64Type
                },
                "_CFNumberGetByteSize" => 8,
                "_CFNumberGetValue" => {
                    let kind = registers[1];
                    let out_ptr = registers[2];
                    let val_f = match foundation.objects.get(&registers[0]).map(|o| &o.kind) {
                        Some(SyntheticObjectKind::NumberInt(v)) => Some((*v, *v as f64)),
                        Some(SyntheticObjectKind::NumberFloat(v)) => Some((*v as i64, *v)),
                        Some(SyntheticObjectKind::NumberBool(b)) => {
                            let i = i64::from(*b);
                            Some((i, i as f64))
                        }
                        _ => None,
                    };
                    if let Some((iv, fv)) = val_f
                        && out_ptr != 0
                    {
                        let bytes: Vec<u8> = match kind {
                            1 | 7 => vec![iv as i8 as u8],
                            2 | 8 => (iv as i16).to_le_bytes().to_vec(),
                            3 | 9 => (iv as i32).to_le_bytes().to_vec(),
                            5 | 12 => (fv as f32).to_le_bytes().to_vec(),
                            6 | 13 | 16 => fv.to_le_bytes().to_vec(),
                            _ => iv.to_le_bytes().to_vec(),
                        };
                        writable_slice(out_ptr, bytes.len(), &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable CFNumberGetValue output.")?
                            .copy_from_slice(&bytes);
                        1
                    } else {
                        0
                    }
                }
                "_CGRectGetMinX" | "_CGRectGetMinY" | "_CGRectGetMaxX" | "_CGRectGetMaxY"
                | "_CGRectGetMidY" | "_CGRectGetWidth" | "_CGRectGetHeight" => {
                    let r = read_rect(&vectors).map(f64::from_bits);
                    let (x, y, w, h) = (r[0], r[1], r[2], r[3]);
                    let val = match name.as_str() {
                        "_CGRectGetMinX" => x.min(x + w),
                        "_CGRectGetMinY" => y.min(y + h),
                        "_CGRectGetMaxX" => x.max(x + w),
                        "_CGRectGetMaxY" => y.max(y + h),
                        "_CGRectGetMidY" => y + 0.5 * h,
                        "_CGRectGetWidth" => w.abs(),
                        _ => h.abs(),
                    };
                    vectors[0] = [0; 16];
                    vectors[0][..8].copy_from_slice(&val.to_le_bytes());
                    0
                }
                "_CGRectIsEmpty" => {
                    let r = read_rect(&vectors).map(f64::from_bits);
                    u64::from(!r[0].is_finite() || !r[1].is_finite() || r[2] == 0.0 || r[3] == 0.0)
                }
                "_CGRectIsNull" => {
                    let r = read_rect(&vectors).map(f64::from_bits);
                    u64::from(r[0].is_infinite() || r[1].is_infinite())
                }
                "_CGRectEqualToRect" => {
                    let a = read_rect(&vectors);
                    let b: [u64; 4] = std::array::from_fn(|i| {
                        u64::from_le_bytes(vectors[4 + i][..8].try_into().unwrap())
                    });
                    u64::from(a == b)
                }
                "_CGRectContainsPoint" => {
                    let r = read_rect(&vectors).map(f64::from_bits);
                    let px = f64::from_le_bytes(vectors[4][..8].try_into().unwrap());
                    let py = f64::from_le_bytes(vectors[5][..8].try_into().unwrap());
                    let inside =
                        px >= r[0] && px < r[0] + r[2] && py >= r[1] && py < r[1] + r[3];
                    u64::from(inside)
                }
                "_CGRectInset" => {
                    let r = read_rect(&vectors).map(f64::from_bits);
                    let dx = f64::from_le_bytes(vectors[4][..8].try_into().unwrap());
                    let dy = f64::from_le_bytes(vectors[5][..8].try_into().unwrap());
                    let out = [r[0] + dx, r[1] + dy, r[2] - 2.0 * dx, r[3] - 2.0 * dy];
                    return_rect(&mut vectors, out.map(f64::to_bits));
                    0
                }
                "_CGRectIntersection" => {
                    let a = read_rect(&vectors).map(f64::from_bits);
                    let b: [f64; 4] = std::array::from_fn(|i| {
                        f64::from_le_bytes(vectors[4 + i][..8].try_into().unwrap())
                    });
                    let x0 = a[0].max(b[0]);
                    let y0 = a[1].max(b[1]);
                    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
                    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
                    let out = if x1 > x0 && y1 > y0 {
                        [x0, y0, x1 - x0, y1 - y0]
                    } else {
                        [f64::INFINITY, f64::INFINITY, 0.0, 0.0]
                    };
                    return_rect(&mut vectors, out.map(f64::to_bits));
                    0
                }
                "_CGAffineTransformMakeScale" => {
                    let sx = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let sy = f64::from_le_bytes(vectors[1][..8].try_into().unwrap());
                    let out = [sx, 0.0, 0.0, sy, 0.0, 0.0];
                    if registers[8] != 0
                        && let Some(slot) =
                            writable_slice(registers[8], 48, &mut threads, &mut heap, &mut data)
                    {
                        for (i, val) in out.iter().enumerate() {
                            slot[i * 8..i * 8 + 8].copy_from_slice(&val.to_le_bytes());
                        }
                    }
                    0
                }
                "_CGAffineTransformConcat" => {
                    let read_t = |ptr: u64| -> [f64; 6] {
                        let mut t = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
                        if let Some(b) =
                            guest_bytes_at(ptr, readable_regions(&text, &threads, &heap, &data))
                            && b.len() >= 48
                        {
                            for i in 0..6 {
                                t[i] = f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
                            }
                        }
                        t
                    };
                    let a = read_t(registers[0]);
                    let b = read_t(registers[1]);
                    let out = [
                        a[0] * b[0] + a[1] * b[2],
                        a[0] * b[1] + a[1] * b[3],
                        a[2] * b[0] + a[3] * b[2],
                        a[2] * b[1] + a[3] * b[3],
                        a[4] * b[0] + a[5] * b[2] + b[4],
                        a[4] * b[1] + a[5] * b[3] + b[5],
                    ];
                    if registers[8] != 0
                        && let Some(slot) =
                            writable_slice(registers[8], 48, &mut threads, &mut heap, &mut data)
                    {
                        for (i, val) in out.iter().enumerate() {
                            slot[i * 8..i * 8 + 8].copy_from_slice(&val.to_le_bytes());
                        }
                    }
                    0
                }
                "_CGAffineTransformInvert" => {
                    let mut t = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
                    if let Some(b) = guest_bytes_at(
                        registers[0],
                        readable_regions(&text, &threads, &heap, &data),
                    ) && b.len() >= 48
                    {
                        for i in 0..6 {
                            t[i] = f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
                        }
                    }
                    let det = t[0] * t[3] - t[1] * t[2];
                    let out = if det.abs() > 1e-12 {
                        let inv = 1.0 / det;
                        let a = t[3] * inv;
                        let b = -t[1] * inv;
                        let c = -t[2] * inv;
                        let d = t[0] * inv;
                        [a, b, c, d, -(t[4] * a + t[5] * c), -(t[4] * b + t[5] * d)]
                    } else {
                        t
                    };
                    if registers[8] != 0
                        && let Some(slot) =
                            writable_slice(registers[8], 48, &mut threads, &mut heap, &mut data)
                    {
                        for (i, val) in out.iter().enumerate() {
                            slot[i * 8..i * 8 + 8].copy_from_slice(&val.to_le_bytes());
                        }
                    }
                    0
                }
                "_CGRectApplyAffineTransform" => {
                    let rx = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let ry = f64::from_le_bytes(vectors[1][..8].try_into().unwrap());
                    let rw = f64::from_le_bytes(vectors[2][..8].try_into().unwrap());
                    let rh = f64::from_le_bytes(vectors[3][..8].try_into().unwrap());
                    let mut t = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
                    if let Some(b) = guest_bytes_at(
                        registers[0],
                        readable_regions(&text, &threads, &heap, &data),
                    ) && b.len() >= 48
                    {
                        for i in 0..6 {
                            t[i] = f64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
                        }
                    }
                    let corners = [
                        (rx, ry),
                        (rx + rw, ry),
                        (rx, ry + rh),
                        (rx + rw, ry + rh),
                    ];
                    let mut min_x = f64::INFINITY;
                    let mut min_y = f64::INFINITY;
                    let mut max_x = f64::NEG_INFINITY;
                    let mut max_y = f64::NEG_INFINITY;
                    for (px, py) in corners {
                        let tx = t[0] * px + t[2] * py + t[4];
                        let ty = t[1] * px + t[3] * py + t[5];
                        min_x = min_x.min(tx);
                        min_y = min_y.min(ty);
                        max_x = max_x.max(tx);
                        max_y = max_y.max(ty);
                    }
                    return_rect(
                        &mut vectors,
                        [min_x, min_y, max_x - min_x, max_y - min_y].map(f64::to_bits),
                    );
                    0
                }
                "_CATransform3DMakeScale" => {
                    let sx = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let sy = f64::from_le_bytes(vectors[1][..8].try_into().unwrap());
                    let sz = f64::from_le_bytes(vectors[2][..8].try_into().unwrap());
                    if registers[8] != 0
                        && let Some(slot) =
                            writable_slice(registers[8], 128, &mut threads, &mut heap, &mut data)
                    {
                        slot.fill(0);
                        slot[0..8].copy_from_slice(&sx.to_le_bytes());
                        slot[40..48].copy_from_slice(&sy.to_le_bytes());
                        slot[80..88].copy_from_slice(&sz.to_le_bytes());
                        slot[120..128].copy_from_slice(&1.0_f64.to_le_bytes());
                    }
                    0
                }
                "_CATransform3DConcat" => {
                    let bytes = guest_bytes_at(
                        registers[0],
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|b| b.get(..128))
                    .map(|b| b.to_vec());
                    if registers[8] != 0
                        && let Some(b) = bytes
                        && let Some(slot) =
                            writable_slice(registers[8], 128, &mut threads, &mut heap, &mut data)
                    {
                        slot.copy_from_slice(&b);
                    }
                    0
                }
                "_CGColorSpaceCreateDeviceRGB"
                | "_CGColorSpaceCreateWithName"
                | "_CGColorSpaceCreateICCBased"
                | "_CGColorCreate"
                | "_CGPathCreateMutable"
                | "_CGPathCreateWithRect"
                | "_CGPathCreateWithRoundedRect"
                | "_CGPathCreateCopyByTransformingPath"
                | "_CGDataProviderCreateWithCFData"
                | "_CGDataProviderCreateWithData"
                | "_CGImageCreate"
                | "_CGImageSourceCreateWithDataProvider"
                | "_CGImageSourceCreateImageAtIndex"
                | "_CGImageSourceCopyPropertiesAtIndex" => {
                    foundation.alloc(SyntheticObjectKind::PlainObject, false)?
                }
                "_CGColorSpaceGetName" => {
                    intern_nsstring(b"kCGColorSpaceSRGB", &mut object_strings, &mut data)?
                }
                "_CGBitmapContextCreate" => foundation.alloc(
                    SyntheticObjectKind::NumberInt(registers[2] as i64),
                    false,
                )?,
                "_CGBitmapContextGetHeight" => {
                    match foundation.objects.get(&registers[0]).map(|o| &o.kind) {
                        Some(SyntheticObjectKind::NumberInt(h)) => (*h).max(1) as u64,
                        _ => 64,
                    }
                }
                "_CGContextSetAllowsFontSubpixelPositioning"
                | "_CGContextSetShouldSubpixelPositionFonts"
                | "_CGContextSetAllowsFontSubpixelQuantization"
                | "_CGContextSetShouldSubpixelQuantizeFonts"
                | "_CGContextSetShouldAntialias"
                | "_CGContextSetShouldSmoothFonts"
                | "_CGContextSetTextDrawingMode"
                | "_CGContextSetGrayFillColor"
                | "_CGContextSetFillColorWithColor"
                | "_CGContextSetAlpha"
                | "_CGContextSetBlendMode"
                | "_CGContextSetTextMatrix"
                | "_CGContextSaveGState"
                | "_CGContextRestoreGState"
                | "_CGContextScaleCTM"
                | "_CGContextTranslateCTM"
                | "_CGContextFillRect"
                | "_CGContextAddPath"
                | "_CGContextClip"
                | "_CGContextDrawImage"
                | "_CTFontDrawGlyphs"
                | "_CGPathMoveToPoint"
                | "_CGPathAddLineToPoint"
                | "_CGPathAddQuadCurveToPoint"
                | "_CGPathAddCurveToPoint"
                | "_CGPathCloseSubpath"
                | "_CGPathApply"
                | "_UIGraphicsGetCurrentContext"
                | "_UIAccessibilityPostNotification"
                | "_os_signpost_enabled"
                | "__os_signpost_emit_with_name_impl"
                | "_os_release"
                | "_os_unfair_lock_lock"
                | "_os_unfair_lock_unlock" => 0,
                "_CGPathIsEmpty" => 1,
                "_CGPathRelease" => {
                    if registers[0] != 0 {
                        release_managed_reference(
                            registers[0],
                            &mut view_hierarchy,
                            &mut guest_views,
                            &mut objects,
                            &mut foundation,
                            &mut heap,
                        )?;
                    }
                    0
                }
                "_UIAccessibilityConvertFrameToScreenCoordinates" => 0,
                "_CFBooleanGetTypeID" => 21,
                "_CFGetTypeID" => match foundation.objects.get(&registers[0]).map(|o| &o.kind) {
                    Some(SyntheticObjectKind::NumberBool(_)) => 21,
                    _ => 1,
                },
                "_CFBooleanGetValue" => {
                    match foundation.objects.get(&registers[0]).map(|o| &o.kind) {
                        Some(SyntheticObjectKind::NumberBool(b)) => u64::from(*b),
                        _ => u64::from(registers[0] != 0),
                    }
                }
                "_CFBundleGetMainBundle" => {
                    let info = app_bundle_dir
                        .as_deref()
                        .and_then(simulator_darwin::load_bundle_info);
                    foundation.alloc(
                        SyntheticObjectKind::Bundle {
                            dir: app_bundle_dir.clone(),
                            info,
                        },
                        true,
                    )?
                }
                "_CFBundleCopyResourceURL" => 0,
                "_CFURLCreateFromFileSystemRepresentation" => {
                    let ptr = registers[1];
                    let len = usize::try_from(registers[2]).unwrap_or(0).min(4096);
                    let bytes = guest_bytes_at(ptr, readable_regions(&text, &threads, &heap, &data))
                        .and_then(|b| b.get(..len))
                        .unwrap_or(&[])
                        .to_vec();
                    foundation.alloc(SyntheticObjectKind::Url { path: bytes }, false)?
                }
                "_CFURLCopyFileSystemPath" => {
                    let bytes = match foundation.objects.get(&registers[0]).map(|o| &o.kind) {
                        Some(SyntheticObjectKind::Url { path }) => path.clone(),
                        _ => Vec::new(),
                    };
                    intern_nsstring(&bytes, &mut object_strings, &mut data)?
                }
                "_CFSetCreate" => foundation.alloc(
                    SyntheticObjectKind::MutableSet { items: Vec::new() },
                    false,
                )?,
                "_CFCharacterSetCreateBitmapRepresentation" => {
                    let address = heap.alloc(8192, 16, true)?;
                    foundation.alloc(
                        SyntheticObjectKind::Data {
                            address,
                            length: 8192,
                        },
                        false,
                    )?
                }
                "_CFPropertyListCreateWithData"
                | "_CFStringCreateFromExternalRepresentation" => 0,
                "_CFDictionaryApplyFunction" => 0,
                "_modff" => {
                    let s0 = f32::from_le_bytes(vectors[0][..4].try_into().unwrap());
                    let int_part = s0.trunc();
                    let frac = s0 - int_part;
                    if registers[0] != 0
                        && let Some(slot) =
                            writable_slice(registers[0], 4, &mut threads, &mut heap, &mut data)
                    {
                        slot.copy_from_slice(&int_part.to_le_bytes());
                    }
                    vectors[0] = [0; 16];
                    vectors[0][..4].copy_from_slice(&frac.to_le_bytes());
                    0
                }
                "_modf" => {
                    let d0 = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let int_part = d0.trunc();
                    let frac = d0 - int_part;
                    if registers[0] != 0
                        && let Some(slot) =
                            writable_slice(registers[0], 8, &mut threads, &mut heap, &mut data)
                    {
                        slot.copy_from_slice(&int_part.to_le_bytes());
                    }
                    vectors[0] = [0; 16];
                    vectors[0][..8].copy_from_slice(&frac.to_le_bytes());
                    0
                }
                "_scalbnf" => {
                    let s0 = f32::from_le_bytes(vectors[0][..4].try_into().unwrap());
                    let exp = registers[0] as i32;
                    let res = s0 * 2.0_f32.powi(exp);
                    vectors[0] = [0; 16];
                    vectors[0][..4].copy_from_slice(&res.to_le_bytes());
                    0
                }
                "_scalbn" => {
                    let d0 = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let exp = registers[0] as i32;
                    let res = d0 * 2.0_f64.powi(exp);
                    vectors[0] = [0; 16];
                    vectors[0][..8].copy_from_slice(&res.to_le_bytes());
                    0
                }
                "_memset_pattern16" => {
                    let dst_ptr = registers[0];
                    let pat_ptr = registers[1];
                    let len = usize::try_from(registers[2]).unwrap_or(0);
                    let pat = guest_bytes_at(pat_ptr, readable_regions(&text, &threads, &heap, &data))
                        .and_then(|b| b.get(..16))
                        .map(|b| <[u8; 16]>::try_from(b).unwrap());
                    if let (Some(pat), Some(dst)) = (
                        pat,
                        writable_slice(dst_ptr, len, &mut threads, &mut heap, &mut data),
                    ) {
                        for (i, byte) in dst.iter_mut().enumerate() {
                            *byte = pat[i & 15];
                        }
                    }
                    0
                }
                "_CCRandomGenerateBytes" => {
                    let dst_ptr = registers[0];
                    let len = usize::try_from(registers[1]).unwrap_or(0);
                    if let Some(dst) =
                        writable_slice(dst_ptr, len, &mut threads, &mut heap, &mut data)
                    {
                        let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ (len as u64);
                        for byte in dst.iter_mut() {
                            state ^= state >> 12;
                            state ^= state << 25;
                            state ^= state >> 27;
                            *byte = (state.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 56) as u8;
                        }
                    }
                    0
                }
                "_usleep"
                | "_nanosleep"
                | "_dlclose"
                | "_dlerror"
                | "_objc_sync_enter"
                | "_objc_sync_exit"
                | "_objc_enumerationMutation"
                | "_AudioServicesPlaySystemSound"
                | "_getrusage"
                | "_MTLCreateSystemDefaultDevice"
                | "_IOSurfaceCreate"
                | "_IOSurfaceAlignProperty"
                | "_IOSurfaceSetValue"
                | "_CVBufferRelease"
                | "_CVPixelBufferRelease"
                | "_CVPixelBufferGetWidth"
                | "_CVPixelBufferGetHeight"
                | "_CVPixelBufferGetPixelFormatType"
                | "_CVMetalTextureCacheCreate"
                | "_CVMetalTextureCacheCreateTextureFromImage"
                | "_CVMetalTextureCacheFlush"
                | "_CVMetalTextureGetTexture"
                | "_SecCertificateCreateWithData"
                | "_SecPolicyCreateSSL"
                | "_SecTrustCreateWithCertificates"
                | "_SecTrustEvaluateWithError"
                | "_SecTrustGetTrustResult"
                | "_SecTrustSetAnchorCertificates"
                | "_SecTrustSetAnchorCertificatesOnly"
                | "_voucher_adopt"
                | "_thread_get_state"
                | "_thread_suspend"
                | "_thread_resume"
                | "_catopen"
                | "_catgets"
                | "_catclose"
                | "_fopen"
                | "_fclose"
                | "_fread"
                | "_fwrite"
                | "_fseek"
                | "_fseeko"
                | "_ftell"
                | "_ftello"
                | "_feof"
                | "_ferror"
                | "_fileno"
                | "_fgets"
                | "_fputc"
                | "_fputwc"
                | "_getc"
                | "_getwc"
                | "_ungetc"
                | "_ungetwc"
                | "_rewind"
                | "_setbuf"
                | "_perror"
                | "_opendir"
                | "_fdopendir"
                | "_readdir"
                | "_readdir_r"
                | "_closedir"
                | "_rewinddir"
                | "_chdir"
                | "_faccessat"
                | "_readlink"
                | "_mkdir"
                | "_mkdirat"
                | "_mkdtemp"
                | "_remove"
                | "_rename"
                | "_rmdir"
                | "_symlink"
                | "_unlink"
                | "_copyfile"
                | "_dup"
                | "_dup2"
                | "_fsync"
                | "_ftruncate"
                | "_ioctl"
                | "_tcsetattr"
                | "_getpeername"
                | "_sscanf"
                | "_sscanf_l"
                | "_strftime_l" => 0,
                "_wmemchr" => {
                    let ptr = registers[0];
                    let target = registers[1] as u32;
                    let count = usize::try_from(registers[2]).unwrap_or(0).min(1_048_576);
                    let mut found = 0_u64;
                    if count > 0
                        && let Some(bytes) = guest_bytes_at(
                            ptr,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        && let Some(slice) = bytes.get(..count * 4)
                    {
                        for (i, chunk) in slice.as_chunks::<4>().0.iter().enumerate() {
                            if u32::from_le_bytes(*chunk) == target {
                                found = ptr.wrapping_add((i * 4) as u64);
                                break;
                            }
                        }
                    }
                    found
                }
                "___memcpy_chk" => {
                    let dst_ptr = registers[0];
                    let src_ptr = registers[1];
                    let len = usize::try_from(registers[2]).unwrap_or(0);
                    if len > 0 {
                        let bytes = guest_bytes_at(
                            src_ptr,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|s| s.get(..len))
                        .ok_or("Unmapped ___memcpy_chk source.")?
                        .to_vec();
                        writable_slice(dst_ptr, len, &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable ___memcpy_chk destination.")?
                            .copy_from_slice(&bytes);
                    }
                    dst_ptr
                }
                "___udivti3" => {
                    let num = u128::from(registers[0]) | (u128::from(registers[1]) << 64);
                    let den = u128::from(registers[2]) | (u128::from(registers[3]) << 64);
                    let quot = num.checked_div(den).unwrap_or(0);
                    registers[1] = (quot >> 64) as u64;
                    quot as u64
                }
                "_CFDataAppendBytes" => {
                    let data_ref = registers[0];
                    let src = registers[1];
                    let extra_len = usize::try_from(registers[2]).unwrap_or(0).min(32 * 1024 * 1024);
                    if extra_len > 0
                        && let Some((address, length)) =
                            foundation.objects.get(&data_ref).and_then(|o| match o.kind {
                                SyntheticObjectKind::Data { address, length } => {
                                    Some((address, length))
                                }
                                _ => None,
                            })
                    {
                        let extra = guest_bytes_at(
                            src,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..extra_len))
                        .unwrap_or(&[])
                        .to_vec();
                        let new_len = length + extra.len();
                        let old_off = (address - heap.base()) as usize;
                        let mut combined = Vec::with_capacity(new_len);
                        combined.extend_from_slice(&heap.bytes()[old_off..old_off + length]);
                        combined.extend_from_slice(&extra);
                        let new_addr = heap.alloc(new_len, 16, false)?;
                        let new_off = (new_addr - heap.base()) as usize;
                        heap.bytes_mut()[new_off..new_off + new_len].copy_from_slice(&combined);
                        if address != 0 && heap.size(address) > 0 {
                            heap.free(address)?;
                        }
                        if let Some(obj) = foundation.objects.get_mut(&data_ref) {
                            obj.kind = SyntheticObjectKind::Data {
                                address: new_addr,
                                length: new_len,
                            };
                        }
                    }
                    0
                }
                "_getcwd" => {
                    let buf = registers[0];
                    let size = usize::try_from(registers[1]).unwrap_or(0);
                    if buf != 0
                        && size >= 2
                        && let Some(dst) =
                            writable_slice(buf, 2, &mut threads, &mut heap, &mut data)
                    {
                        dst.copy_from_slice(b"/\0");
                        buf
                    } else {
                        0
                    }
                }
                "__NSGetExecutablePath" => {
                    let buf = registers[0];
                    let size_ptr = registers[1];
                    let path_bytes = argument.as_bytes();
                    let needed = (path_bytes.len() + 1) as u32;
                    let avail = guest_bytes_at(
                        size_ptr,
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|b| u32_at(b, 0).ok())
                    .unwrap_or(0);
                    if let Some(slot) =
                        writable_slice(size_ptr, 4, &mut threads, &mut heap, &mut data)
                    {
                        slot.copy_from_slice(&needed.to_le_bytes());
                    }
                    if buf != 0
                        && avail >= needed
                        && let Some(dst) = writable_slice(
                            buf,
                            needed as usize,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )
                    {
                        dst[..path_bytes.len()].copy_from_slice(path_bytes);
                        dst[path_bytes.len()] = 0;
                        0
                    } else {
                        u64::MAX
                    }
                }
                "_mbrtowc_l" | "_mbrlen_l" => {
                    let pwc = registers[0];
                    let s = registers[1];
                    let n = usize::try_from(registers[2]).unwrap_or(0);
                    if s == 0 || n == 0 {
                        0
                    } else if let Some(b) = guest_bytes_at(
                        s,
                        readable_regions(&text, &threads, &heap, &data),
                    ) && !b.is_empty()
                    {
                        let byte = b[0];
                        if pwc != 0
                            && name == "_mbrtowc_l"
                            && let Some(slot) =
                                writable_slice(pwc, 4, &mut threads, &mut heap, &mut data)
                        {
                            slot.copy_from_slice(&u32::from(byte).to_le_bytes());
                        }
                        u64::from(byte != 0)
                    } else {
                        0
                    }
                }
                "_wcrtomb_l" => {
                    let s = registers[0];
                    let wc = registers[1] as u32;
                    if s == 0 {
                        1
                    } else if let Some(ch) = char::from_u32(wc) {
                        let mut utf8 = [0_u8; 4];
                        let enc = ch.encode_utf8(&mut utf8).as_bytes();
                        if let Some(slot) =
                            writable_slice(s, enc.len(), &mut threads, &mut heap, &mut data)
                        {
                            slot.copy_from_slice(enc);
                        }
                        enc.len() as u64
                    } else {
                        u64::MAX
                    }
                }
                "_mbsrtowcs_l" | "_mbsnrtowcs_l" | "_wcsnrtombs_l" => 0,
                "_CTFontManagerCreateFontDescriptorFromData" => {
                    let Some(SyntheticObjectKind::Data { address, length }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|o| &o.kind)
                        .cloned()
                    else {
                        return Err("CTFontManagerCreateFontDescriptorFromData requires CFData.".into());
                    };
                    let bytes = if length == 0 {
                        Vec::new()
                    } else {
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|slice| slice.get(..length))
                            .ok_or("Unmapped font data buffer.")?
                            .to_vec()
                    };
                    let catalog = fonts.get_or_insert_with(crate::simulator_fonts::discover);
                    if let Some(descriptor) = crate::simulator_fonts::FontDescriptor::from_bytes(bytes) {
                        let index = catalog.len();
                        catalog.push(descriptor);
                        foundation.alloc(SyntheticObjectKind::FontDescriptor { index }, false)?
                    } else {
                        0
                    }
                }
                "_CTFontCollectionCreateFromAvailableFonts" => {
                    fonts.get_or_insert_with(crate::simulator_fonts::discover);
                    foundation.alloc(SyntheticObjectKind::FontCollection, false)?
                }
                "_CTFontDescriptorCreateWithAttributes" => {
                    let Some(SyntheticObjectKind::CfDictionary { entries, .. }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                    else {
                        return Err(
                            "CoreText font descriptor requires a guest attributes dictionary."
                                .into(),
                        );
                    };
                    let memory = |address| {
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                    };
                    let string =
                        |address| read_nsstring(address, &object_strings, &pointer_imports, memory);
                    let mut family = None;
                    let mut postscript_name = None;
                    let mut variations = BTreeMap::new();
                    for &(key, value) in entries {
                        match string(key)?.as_slice() {
                            b"NSFontFamilyAttribute" => family = Some(string(value)?),
                            b"NSFontNameAttribute" => postscript_name = Some(string(value)?),
                            b"NSFontVariationAttribute" => {
                                let Some(SyntheticObjectKind::CfDictionary { entries, .. }) =
                                    foundation.objects.get(&value).map(|object| &object.kind)
                                else {
                                    return Err(
                                        "CoreText variations require a guest dictionary.".into()
                                    );
                                };
                                for &(key, value) in entries {
                                    let Some(SyntheticObjectKind::NumberInt(tag)) =
                                        foundation.objects.get(&key).map(|object| &object.kind)
                                    else {
                                        return Err(
                                            "CoreText variation axes require numeric tags.".into(),
                                        );
                                    };
                                    let axis =
                                        match foundation
                                            .objects
                                            .get(&value)
                                            .map(|object| &object.kind)
                                        {
                                            Some(SyntheticObjectKind::NumberFloat(value)) => *value,
                                            Some(SyntheticObjectKind::NumberInt(value)) => {
                                                *value as f64
                                            }
                                            _ => return Err(
                                                "CoreText variation coordinates require numbers."
                                                    .into(),
                                            ),
                                        };
                                    if !axis.is_finite() {
                                        return Err("Invalid CoreText variation coordinate.".into());
                                    }
                                    variations.insert(*tag as u32, axis);
                                }
                            }
                            _ => {}
                        }
                    }
                    foundation.alloc(
                        SyntheticObjectKind::FontAttributes {
                            family,
                            postscript_name,
                            variations,
                        },
                        false,
                    )?
                }
                "_CTFontCreateUIFontForLanguage"
                | "_CTFontCreateWithFontDescriptor"
                | "_CTFontCreateCopyWithAttributes" => {
                    let size = f64::from_bits(read_rect(&vectors)[0]);
                    if !size.is_finite() || size < 0.0 {
                        return Err("Invalid CoreText font size.".into());
                    }
                    let catalog = fonts.get_or_insert_with(crate::simulator_fonts::discover);
                    if catalog.is_empty() {
                        return Err(
                            "The CoreText font catalog contains no system fallback font.".into(),
                        );
                    }
                    let mut index = 0;
                    let mut default_size = 17.0;
                    let mut variations = BTreeMap::new();
                    let descriptor = match name.as_str() {
                        "_CTFontCreateUIFontForLanguage" => 0,
                        "_CTFontCreateWithFontDescriptor" => registers[0],
                        _ => {
                            let Some(SyntheticObjectKind::Font {
                                index: original,
                                size,
                                variations: settings,
                            }) = foundation
                                .objects
                                .get(&registers[0])
                                .map(|object| &object.kind)
                            else {
                                return Err("Invalid CoreText font.".into());
                            };
                            index = *original;
                            default_size = *size;
                            variations.clone_from(settings);
                            registers[2]
                        }
                    };
                    if name != "_CTFontCreateUIFontForLanguage" && registers[1] != 0 {
                        return Err("CoreText font descriptor transforms are unsupported.".into());
                    }
                    if descriptor != 0 {
                        match foundation
                            .objects
                            .get(&descriptor)
                            .map(|object| &object.kind)
                        {
                            Some(SyntheticObjectKind::FontDescriptor { index: selected }) => {
                                index = *selected
                            }
                            Some(SyntheticObjectKind::FontAttributes {
                                family,
                                postscript_name,
                                variations: settings,
                            }) => {
                                if family.is_some() || postscript_name.is_some() {
                                    index = catalog
                                        .iter()
                                        .position(|face| {
                                            family.as_ref().is_none_or(|name| {
                                                face.family.as_bytes().eq_ignore_ascii_case(name)
                                            }) && postscript_name.as_ref().is_none_or(|name| {
                                                face.postscript_name
                                                    .as_bytes()
                                                    .eq_ignore_ascii_case(name)
                                            })
                                        })
                                        .unwrap_or(index);
                                }
                                variations
                                    .extend(settings.iter().map(|(&tag, &value)| (tag, value)));
                            }
                            _ => return Err("Invalid CoreText font descriptor.".into()),
                        }
                    }
                    variations.retain(|&tag, value| {
                        if let Some(axis) =
                            catalog[index].axes.iter().find(|axis| axis.tag.0 == tag)
                        {
                            *value =
                                value.clamp(f64::from(axis.min_value), f64::from(axis.max_value));
                            true
                        } else {
                            false
                        }
                    });
                    let size = if size == 0.0 { default_size } else { size };
                    foundation.alloc(
                        SyntheticObjectKind::Font {
                            index,
                            size,
                            variations,
                        },
                        false,
                    )?
                }
                "_CTFontCopyGraphicsFont" => {
                    let font = registers[0];
                    if registers[1] != 0
                        && let Some(slot) =
                            writable_slice(registers[1], 8, &mut threads, &mut heap, &mut data)
                    {
                        slot.fill(0);
                    }
                    foundation.retain(font);
                    font
                }
                "_CGFontGetUnitsPerEm" => {
                    let Some(SyntheticObjectKind::Font {
                        index, variations, ..
                    }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                    else {
                        return Err("Invalid CoreGraphics font.".into());
                    };
                    let catalog = fonts
                        .as_ref()
                        .ok_or("CoreText catalog is not initialized.")?;
                    catalog[*index].with_face(variations, |face| u64::from(face.units_per_em()))?
                }
                "_CTFontCopyTable" | "_CGFontCopyTableForTag" => {
                    let tag = registers[1] as u32;
                    let Some(SyntheticObjectKind::Font {
                        index, variations, ..
                    }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                        .cloned()
                    else {
                        return Err("Invalid CoreText font for table copy.".into());
                    };
                    let catalog = fonts
                        .as_ref()
                        .ok_or("CoreText catalog is not initialized.")?;
                    let table_bytes = catalog[index].with_face(&variations, |face| {
                        face.raw_face()
                            .table(ttf_parser::Tag(tag))
                            .map(<[u8]>::to_vec)
                    })?;
                    if let Some(bytes) = table_bytes {
                        allocate_foundation_data(&bytes, &mut foundation, &mut heap)?
                    } else {
                        0
                    }
                }
                "_CTFontCopyAvailableTables" => {
                    let Some(SyntheticObjectKind::Font {
                        index, variations, ..
                    }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                        .cloned()
                    else {
                        return Err("Invalid CoreText font.".into());
                    };
                    let catalog = fonts
                        .as_ref()
                        .ok_or("CoreText catalog is not initialized.")?;
                    let tags: Vec<u64> = catalog[index].with_face(&variations, |face| {
                        let raw = face.raw_face();
                        let candidates: &[[u8; 4]] = &[
                            *b"OS/2", *b"cmap", *b"cvt ", *b"fpgm", *b"glyf", *b"head", *b"hhea",
                            *b"hmtx", *b"loca", *b"maxp", *b"name", *b"post", *b"prep", *b"CFF ",
                            *b"CFF2", *b"GDEF", *b"GPOS", *b"GSUB", *b"fvar", *b"avar", *b"gvar",
                            *b"HVAR", *b"STAT", *b"kern", *b"COLR", *b"CPAL", *b"sbix", *b"CBDT",
                            *b"CBLC", *b"SVG ",
                        ];
                        candidates
                            .iter()
                            .filter_map(|bytes| {
                                let t = ttf_parser::Tag::from_bytes(bytes);
                                raw.table(t).map(|_| u64::from(t.0))
                            })
                            .collect()
                    })?;
                    foundation.alloc(SyntheticObjectKind::Array { items: tags }, false)?
                }
                "_CTFontGetGlyphsForCharacters" => {
                    let font_ref = registers[0];
                    let chars_ptr = registers[1];
                    let glyphs_ptr = registers[2];
                    let count = usize::try_from(registers[3]).unwrap_or(0).min(65_536);
                    let Some(SyntheticObjectKind::Font {
                        index, variations, ..
                    }) = foundation
                        .objects
                        .get(&font_ref)
                        .map(|object| &object.kind)
                        .cloned()
                    else {
                        return Err("Invalid CoreText font.".into());
                    };
                    let units: Vec<u16> = if count == 0 {
                        Vec::new()
                    } else {
                        let bytes = guest_bytes_at(
                            chars_ptr,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..count * 2))
                        .ok_or("Unmapped UniChar array.")?;
                        bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_le_bytes(*c))
                            .collect()
                    };
                    let catalog = fonts
                        .as_ref()
                        .ok_or("CoreText catalog is not initialized.")?;
                    let (glyphs, all_mapped) = catalog[index].with_face(&variations, |face| {
                        let mut out = vec![0_u16; count];
                        let mut all = true;
                        let mut i = 0;
                        while i < units.len() {
                            let u = units[i];
                            let (ch, step) = if (0xd800..=0xdbff).contains(&u)
                                && i + 1 < units.len()
                                && (0xdc00..=0xdfff).contains(&units[i + 1])
                            {
                                let cp = 0x10000
                                    + ((u32::from(u) - 0xd800) << 10)
                                    + (u32::from(units[i + 1]) - 0xdc00);
                                (char::from_u32(cp), 2)
                            } else {
                                (char::from_u32(u32::from(u)), 1)
                            };
                            if let Some(gid) = ch.and_then(|c| face.glyph_index(c)) {
                                out[i] = gid.0;
                            } else {
                                all = false;
                            }
                            i += step;
                        }
                        (out, all)
                    })?;
                    if count > 0 {
                        let dst = writable_slice(
                            glyphs_ptr,
                            count * 2,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )
                        .ok_or("Unwritable CGGlyph output array.")?;
                        for (i, gid) in glyphs.into_iter().enumerate() {
                            dst[i * 2..i * 2 + 2].copy_from_slice(&gid.to_le_bytes());
                        }
                    }
                    u64::from(all_mapped)
                }
                "_CTFontGetAdvancesForGlyphs" => {
                    let font_ref = registers[0];
                    let glyphs_ptr = registers[2];
                    let advances_ptr = registers[3];
                    let count = usize::try_from(registers[4]).unwrap_or(0).min(65_536);
                    let Some(SyntheticObjectKind::Font {
                        index,
                        size,
                        variations,
                    }) = foundation
                        .objects
                        .get(&font_ref)
                        .map(|object| &object.kind)
                        .cloned()
                    else {
                        return Err("Invalid CoreText font.".into());
                    };
                    let gids: Vec<u16> = if count == 0 {
                        Vec::new()
                    } else {
                        let bytes = guest_bytes_at(
                            glyphs_ptr,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..count * 2))
                        .ok_or("Unmapped CGGlyph array.")?;
                        bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_le_bytes(*c))
                            .collect()
                    };
                    let catalog = fonts
                        .as_ref()
                        .ok_or("CoreText catalog is not initialized.")?;
                    let (advances, total) = catalog[index].with_face(&variations, |face| {
                        let scale = size / f64::from(face.units_per_em()).max(1.0);
                        let mut advs = Vec::with_capacity(gids.len());
                        let mut sum = 0.0_f64;
                        for gid in gids {
                            let adv = f64::from(
                                face.glyph_hor_advance(ttf_parser::GlyphId(gid))
                                    .unwrap_or(0),
                            ) * scale;
                            advs.push(adv);
                            sum += adv;
                        }
                        (advs, sum)
                    })?;
                    if advances_ptr != 0 && count > 0 {
                        let dst = writable_slice(
                            advances_ptr,
                            count * 16,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )
                        .ok_or("Unwritable CGSize advances output.")?;
                        for (i, adv) in advances.into_iter().enumerate() {
                            dst[i * 16..i * 16 + 8].copy_from_slice(&adv.to_le_bytes());
                            dst[i * 16 + 8..i * 16 + 16].fill(0);
                        }
                    }
                    vectors[0] = [0; 16];
                    vectors[0][..8].copy_from_slice(&total.to_le_bytes());
                    0
                }
                "_CTFontGetBoundingRectsForGlyphs" => {
                    let font_ref = registers[0];
                    let glyphs_ptr = registers[2];
                    let rects_ptr = registers[3];
                    let count = usize::try_from(registers[4]).unwrap_or(0).min(65_536);
                    let Some(SyntheticObjectKind::Font {
                        index,
                        size,
                        variations,
                    }) = foundation
                        .objects
                        .get(&font_ref)
                        .map(|object| &object.kind)
                        .cloned()
                    else {
                        return Err("Invalid CoreText font.".into());
                    };
                    let gids: Vec<u16> = if count == 0 {
                        Vec::new()
                    } else {
                        let bytes = guest_bytes_at(
                            glyphs_ptr,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..count * 2))
                        .ok_or("Unmapped CGGlyph array.")?;
                        bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|c| u16::from_le_bytes(*c))
                            .collect()
                    };
                    let catalog = fonts
                        .as_ref()
                        .ok_or("CoreText catalog is not initialized.")?;
                    let (rects, union) = catalog[index].with_face(&variations, |face| {
                        let scale = size / f64::from(face.units_per_em()).max(1.0);
                        let mut out = Vec::with_capacity(gids.len());
                        let mut min_x = f64::INFINITY;
                        let mut min_y = f64::INFINITY;
                        let mut max_x = f64::NEG_INFINITY;
                        let mut max_y = f64::NEG_INFINITY;
                        for gid in gids {
                            let r = if let Some(bb) =
                                face.glyph_bounding_box(ttf_parser::GlyphId(gid))
                            {
                                let x = f64::from(bb.x_min) * scale;
                                let y = f64::from(bb.y_min) * scale;
                                let w = f64::from(bb.x_max - bb.x_min) * scale;
                                let h = f64::from(bb.y_max - bb.y_min) * scale;
                                min_x = min_x.min(x);
                                min_y = min_y.min(y);
                                max_x = max_x.max(x + w);
                                max_y = max_y.max(y + h);
                                [x, y, w, h]
                            } else {
                                [0.0, 0.0, 0.0, 0.0]
                            };
                            out.push(r);
                        }
                        let union = if min_x.is_finite() {
                            [min_x, min_y, max_x - min_x, max_y - min_y]
                        } else {
                            [0.0, 0.0, 0.0, 0.0]
                        };
                        (out, union)
                    })?;
                    if rects_ptr != 0 && count > 0 {
                        let dst = writable_slice(
                            rects_ptr,
                            count * 32,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )
                        .ok_or("Unwritable CGRect bounding rects output.")?;
                        for (i, r) in rects.into_iter().enumerate() {
                            for (j, val) in r.iter().enumerate() {
                                dst[i * 32 + j * 8..i * 32 + (j + 1) * 8]
                                    .copy_from_slice(&val.to_le_bytes());
                            }
                        }
                    }
                    return_rect(&mut vectors, union.map(f64::to_bits));
                    0
                }
                "_CTFontCreateCopyWithSymbolicTraits" => {
                    let size = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let Some(SyntheticObjectKind::Font {
                        index,
                        size: old_size,
                        variations,
                    }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|o| &o.kind)
                        .cloned()
                    else {
                        return Err("Invalid CoreText font.".into());
                    };
                    foundation.alloc(
                        SyntheticObjectKind::Font {
                            index,
                            size: if size.is_finite() && size > 0.0 {
                                size
                            } else {
                                old_size
                            },
                            variations,
                        },
                        false,
                    )?
                }
                "_CTFontCreateForString" => {
                    let current = registers[0];
                    let Some(SyntheticObjectKind::Font {
                        index,
                        size,
                        variations,
                    }) = foundation
                        .objects
                        .get(&current)
                        .map(|o| &o.kind)
                        .cloned()
                    else {
                        return Err("Invalid CoreText font.".into());
                    };
                    let mut chosen = index;
                    if registers[1] != 0
                        && let Ok(text_bytes) = read_nsstring(
                            registers[1],
                            &object_strings,
                            &pointer_imports,
                            |addr| {
                                guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                            },
                        )
                        && let Ok(s) = std::str::from_utf8(&text_bytes)
                        && let Some(ch) = s.chars().next()
                        && let Some(catalog) = fonts.as_ref()
                    {
                        let has_glyph = |idx: usize| {
                            catalog[idx]
                                .with_face(&BTreeMap::new(), |face| face.glyph_index(ch).is_some())
                                .unwrap_or(false)
                        };
                        if !has_glyph(chosen)
                            && let Some(found) = (0..catalog.len()).find(|&i| has_glyph(i))
                        {
                            chosen = found;
                        }
                    }
                    foundation.alloc(
                        SyntheticObjectKind::Font {
                            index: chosen,
                            size,
                            variations,
                        },
                        false,
                    )?
                }
                "_CTFontCopyVariation" | "_CTFontCopyVariationAxes" | "_CTFontCopyAttribute"
                | "_CTFontCopyCharacterSet" | "_CTFontCopyLocalizedName"
                | "_CTFontCreatePathForGlyph" => 0,
                "_CTFontDescriptorCreateMatchingFontDescriptor" => {
                    let desc = registers[0];
                    let resolved = match foundation.objects.get(&desc).map(|o| &o.kind).cloned() {
                        Some(SyntheticObjectKind::FontDescriptor { index }) => Some(index),
                        Some(SyntheticObjectKind::FontAttributes {
                            family,
                            postscript_name,
                            ..
                        }) => {
                            let catalog =
                                fonts.get_or_insert_with(crate::simulator_fonts::discover);
                            catalog.iter().position(|face| {
                                family.as_ref().is_none_or(|n| {
                                    face.family.as_bytes().eq_ignore_ascii_case(n)
                                }) && postscript_name.as_ref().is_none_or(|n| {
                                    face.postscript_name.as_bytes().eq_ignore_ascii_case(n)
                                })
                            })
                        }
                        _ => None,
                    };
                    if let Some(index) = resolved {
                        foundation
                            .alloc(SyntheticObjectKind::FontDescriptor { index }, false)?
                    } else {
                        0
                    }
                }
                "_CTFontDescriptorCreateMatchingFontDescriptors" => {
                    let catalog = fonts.get_or_insert_with(crate::simulator_fonts::discover);
                    let mut items = Vec::new();
                    match foundation
                        .objects
                        .get(&registers[0])
                        .map(|o| &o.kind)
                        .cloned()
                    {
                        Some(SyntheticObjectKind::FontDescriptor { index }) => {
                            items.push(
                                foundation
                                    .alloc(SyntheticObjectKind::FontDescriptor { index }, false)?,
                            );
                        }
                        Some(SyntheticObjectKind::FontAttributes {
                            family,
                            postscript_name,
                            ..
                        }) => {
                            for (index, face) in catalog.iter().enumerate() {
                                if family.as_ref().is_none_or(|n| {
                                    face.family.as_bytes().eq_ignore_ascii_case(n)
                                }) && postscript_name.as_ref().is_none_or(|n| {
                                    face.postscript_name.as_bytes().eq_ignore_ascii_case(n)
                                }) {
                                    items.push(foundation.alloc(
                                        SyntheticObjectKind::FontDescriptor { index },
                                        false,
                                    )?);
                                }
                            }
                        }
                        _ => {}
                    }
                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                }
                "_CTFontCopyFamilyName"
                | "_CTFontCopyFullName"
                | "_CTFontCopyPostScriptName"
                | "_CTFontCopyFontDescriptor"
                | "_CTFontGetSize" => {
                    let Some(SyntheticObjectKind::Font { index, size, .. }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                    else {
                        return Err("Invalid CoreText font.".into());
                    };
                    if name == "_CTFontGetSize" {
                        vectors[0] = [0; 16];
                        vectors[0][..8].copy_from_slice(&size.to_le_bytes());
                        0
                    } else if name == "_CTFontCopyFontDescriptor" {
                        foundation
                            .alloc(SyntheticObjectKind::FontDescriptor { index: *index }, false)?
                    } else {
                        let descriptor = &fonts
                            .as_ref()
                            .ok_or("CoreText catalog is not initialized.")?[*index];
                        let value = match name.as_str() {
                            "_CTFontCopyFamilyName" => &descriptor.family,
                            "_CTFontCopyFullName" => &descriptor.full_name,
                            _ => &descriptor.postscript_name,
                        };
                        intern_nsstring(value.as_bytes(), &mut object_strings, &mut data)?
                    }
                }
                "_CTFontGetSymbolicTraits"
                | "_CTFontGetGlyphCount"
                | "_CTFontGetUnitsPerEm"
                | "_CTFontGetAscent"
                | "_CTFontGetDescent"
                | "_CTFontGetLeading"
                | "_CTFontGetCapHeight"
                | "_CTFontGetXHeight"
                | "_CTFontGetSlantAngle"
                | "_CTFontGetUnderlinePosition"
                | "_CTFontGetUnderlineThickness"
                | "_CTFontGetBoundingBox" => {
                    let Some(SyntheticObjectKind::Font {
                        index,
                        size,
                        variations,
                    }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                    else {
                        return Err("Invalid CoreText font.".into());
                    };
                    let catalog = fonts
                        .as_ref()
                        .ok_or("CoreText catalog is not initialized.")?;
                    catalog[*index].with_face(variations, |face| {
                        let scale = *size / f64::from(face.units_per_em());
                        let metric = match name.as_str() {
                            "_CTFontGetUnitsPerEm" => return u64::from(face.units_per_em()),
                            "_CTFontGetGlyphCount" => return u64::from(face.number_of_glyphs()),
                            "_CTFontGetSymbolicTraits" => {
                                let width = face.width().to_number();
                                let color = [b"sbix", b"COLR", b"SVG "].iter().any(|tag| {
                                    face.raw_face()
                                        .table(ttf_parser::Tag::from_bytes(tag))
                                        .is_some()
                                });
                                return u64::from(face.is_italic() || face.is_oblique())
                                    | (u64::from(face.is_bold()) << 1)
                                    | (u64::from(width > 5) << 5)
                                    | (u64::from(width < 5) << 6)
                                    | (u64::from(face.is_monospaced()) << 10)
                                    | (u64::from(color) << 13);
                            }
                            "_CTFontGetBoundingBox" => {
                                let rect = face.global_bounding_box();
                                let geometry = [
                                    f64::from(rect.x_min),
                                    f64::from(rect.y_min),
                                    f64::from(rect.x_max) - f64::from(rect.x_min),
                                    f64::from(rect.y_max) - f64::from(rect.y_min),
                                ];
                                return_rect(
                                    &mut vectors,
                                    geometry.map(|value| (value * scale).to_bits()),
                                );
                                return 0;
                            }
                            "_CTFontGetSlantAngle" => f64::from(face.italic_angle()),
                            "_CTFontGetAscent" => f64::from(face.ascender()) * scale,
                            "_CTFontGetDescent" => -f64::from(face.descender()) * scale,
                            "_CTFontGetLeading" => f64::from(face.line_gap()) * scale,
                            "_CTFontGetCapHeight" => {
                                f64::from(face.capital_height().unwrap_or(0)) * scale
                            }
                            "_CTFontGetXHeight" => f64::from(face.x_height().unwrap_or(0)) * scale,
                            "_CTFontGetUnderlinePosition" => face
                                .underline_metrics()
                                .map_or(0.0, |line| f64::from(line.position) * scale),
                            _ => face
                                .underline_metrics()
                                .map_or(0.0, |line| f64::from(line.thickness) * scale),
                        };
                        vectors[0] = [0; 16];
                        vectors[0][..8].copy_from_slice(&metric.to_le_bytes());
                        0
                    })?
                }
                "_CTFontCollectionCreateMatchingFontDescriptors" => {
                    if !matches!(
                        foundation
                            .objects
                            .get(&registers[0])
                            .map(|object| &object.kind),
                        Some(SyntheticObjectKind::FontCollection)
                    ) {
                        return Err("Invalid CoreText font collection.".into());
                    }
                    let count = fonts.as_ref().map_or(0, Vec::len);
                    let mut items = Vec::with_capacity(count);
                    for index in 0..count {
                        items.push(
                            foundation
                                .alloc(SyntheticObjectKind::FontDescriptor { index }, true)?,
                        );
                    }
                    foundation.alloc(SyntheticObjectKind::Array { items }, false)?
                }
                "_CTFontDescriptorCopyAttribute" => {
                    let Some(SyntheticObjectKind::FontDescriptor { index }) = foundation
                        .objects
                        .get(&registers[0])
                        .map(|object| &object.kind)
                    else {
                        return Err("Invalid CoreText font descriptor.".into());
                    };
                    let attribute = read_nsstring(
                        registers[1],
                        &object_strings,
                        &pointer_imports,
                        |address| {
                            guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                        },
                    )?;
                    let descriptor = &fonts
                        .as_ref()
                        .ok_or("CoreText catalog is not initialized.")?[*index];
                    let value = match attribute.as_slice() {
                        b"NSFontFamilyAttribute" => Some(&descriptor.family),
                        b"NSFontDisplayNameAttribute" => Some(&descriptor.full_name),
                        b"NSFontNameAttribute" => Some(&descriptor.postscript_name),
                        _ => None,
                    };
                    if let Some(name) = value {
                        intern_nsstring(name.as_bytes(), &mut object_strings, &mut data)?
                    } else {
                        0
                    }
                }
                "_CFRetain" | "_CFRelease" => {
                    let value = registers[0];
                    if value != 0 {
                        if name == "_CFRelease" {
                            release_managed_reference(
                                value,
                                &mut view_hierarchy,
                                &mut guest_views,
                                &mut objects,
                                &mut foundation,
                                &mut heap,
                            )?;
                        } else {
                            foundation.retain(value);
                        }
                    }
                    value
                }
                "__tlv_bootstrap" => {
                    let descriptor = registers[0];
                    if let Some(&slot) = threads[current_tid].tlv_storage.get(&descriptor) {
                        slot
                    } else {
                        let slot = heap.alloc(64, 16, true)?;
                        threads[current_tid].tlv_storage.insert(descriptor, slot);
                        slot
                    }
                }
                "_pthread_attr_init"
                | "_pthread_attr_destroy"
                | "_pthread_attr_setdetachstate"
                | "_pthread_attr_setstacksize"
                | "_pthread_detach"
                | "_pthread_set_qos_class_self_np"
                | "_pthread_getschedparam"
                | "_pthread_setschedparam"
                | "_pthread_sigmask"
                | "_pthread_atfork"
                | "_pthread_condattr_init"
                | "_pthread_condattr_destroy"
                | "_pthread_cond_init"
                | "_pthread_cond_destroy"
                | "_pthread_mutexattr_init"
                | "_pthread_mutexattr_destroy" => 0,
                "_pthread_mutexattr_settype" => {
                    if let Some(slot) =
                        writable_slice(registers[0], 4, &mut threads, &mut heap, &mut data)
                    {
                        slot.copy_from_slice(&(registers[1] as u32).to_le_bytes());
                    }
                    0
                }
                "_pthread_mutex_init" => {
                    let mutex = registers[0];
                    let attr = registers[1];
                    let recursive = if attr != 0 {
                        guest_bytes_at(attr, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| u32_at(b, 0).ok())
                            .is_some_and(|kind| kind == 2)
                    } else {
                        false
                    };
                    let entry = sync.mutexes.entry(mutex).or_default();
                    entry.recursive = recursive;
                    0
                }
                "_pthread_mutex_destroy" => {
                    sync.mutexes.remove(&registers[0]);
                    0
                }
                "_pthread_create" => {
                    let tid_out = registers[0];
                    let start_routine = registers[2];
                    let arg = registers[3];
                    if threads.len() >= MAX_GUEST_THREADS {
                        return Err("Guest thread count exceeds simulator budget.".into());
                    }
                    let id = threads.len();
                    let handle = GUEST_MAIN_THREAD + id as u64 * 8;
                    let stack_top = STACK_TOP - id as u64 * THREAD_STACK_STRIDE;
                    threads.push(GuestThread::new(
                        id,
                        handle,
                        stack_top,
                        THREAD_STACK_SIZE,
                        start_routine,
                        THREAD_EXIT_RETURN,
                        &[arg],
                    ));
                    writable_slice(tid_out, 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!(
                                "pthread_create output outside writable memory at {tid_out:#x}."
                            )
                        })?
                        .copy_from_slice(&handle.to_le_bytes());
                    0
                }
                "_pthread_join" => {
                    let target = registers[0];
                    let retval_out = registers[1];
                    if let Some(t) = threads.iter().find(|t| t.handle == target) {
                        if let ThreadState::Exited(val) = t.state {
                            if retval_out != 0 {
                                writable_slice(retval_out, 8, &mut threads, &mut heap, &mut data)
                                    .ok_or_else(|| {
                                        format!(
                                            "pthread_join output outside writable memory at {retval_out:#x}."
                                        )
                                    })?
                                    .copy_from_slice(&val.to_le_bytes());
                            }
                            0
                        } else {
                            threads[current_tid].state = ThreadState::BlockedOnJoin {
                                target,
                                retval_out,
                                return_pc: registers[30],
                            };
                            yield_to_next_thread!();
                            continue;
                        }
                    } else {
                        3 // ESRCH
                    }
                }
                "_pthread_setname_np" => {
                    let raw = guest_string(registers[0])?;
                    threads[current_tid].name = String::from_utf8_lossy(raw).into_owned();
                    0
                }
                "_pthread_getname_np" => {
                    let target = registers[0];
                    let buf = registers[1];
                    let len = registers[2] as usize;
                    if len > 0
                        && let Some(bytes) = threads
                            .iter()
                            .find(|t| t.handle == target)
                            .map(|t| t.name.as_bytes().to_vec())
                    {
                        let copy_len = bytes.len().min(len - 1);
                        if let Some(dst) =
                            writable_slice(buf, copy_len + 1, &mut threads, &mut heap, &mut data)
                        {
                            dst[..copy_len].copy_from_slice(&bytes[..copy_len]);
                            dst[copy_len] = 0;
                        }
                    }
                    0
                }
                "_pthread_get_stackaddr_np" => threads
                    .iter()
                    .find(|t| t.handle == registers[0])
                    .map_or(0, |t| t.stack_base + t.stack.len() as u64),
                "_pthread_get_stacksize_np" => threads
                    .iter()
                    .find(|t| t.handle == registers[0])
                    .map_or(0, |t| t.stack.len() as u64),
                "_pthread_key_create" => {
                    sync.next_pthread_key += 1;
                    let key = sync.next_pthread_key;
                    writable_slice(registers[0], 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!(
                                "pthread_key_create output outside writable memory at {:#x}.",
                                registers[0]
                            )
                        })?
                        .copy_from_slice(&key.to_le_bytes());
                    0
                }
                "_pthread_getspecific" => threads[current_tid]
                    .pthread_specific
                    .get(&registers[0])
                    .copied()
                    .unwrap_or(0),
                "_pthread_setspecific" => {
                    threads[current_tid]
                        .pthread_specific
                        .insert(registers[0], registers[1]);
                    0
                }
                "_pthread_self" => threads[current_tid].handle,
                "_task_threads" => {
                    let port_out = registers[1];
                    let count_out = registers[2];
                    if registers[0] != 1 {
                        4 // KERN_INVALID_ARGUMENT
                    } else {
                        let ports: Vec<_> = threads
                            .iter()
                            .filter(|thread| !matches!(thread.state, ThreadState::Exited(_)))
                            .map(|thread| thread.mach_port as u32)
                            .collect();
                        let bytes_len = (ports.len() * 4).next_multiple_of(4096);
                        if total_mmap_bytes
                            .checked_add(bytes_len)
                            .is_none_or(|size| size > GUEST_MMAP_LIMIT)
                        {
                            return Err(
                                "Guest task_threads allocation exceeds the mapping budget.".into(),
                            );
                        }
                        if writable_slice(port_out, 8, &mut threads, &mut heap, &mut data).is_none()
                            || writable_slice(count_out, 4, &mut threads, &mut heap, &mut data)
                                .is_none()
                        {
                            return Err("Unwritable guest task_threads output.".into());
                        }
                        let address = next_mmap_addr;
                        let mut bytes = vec![0_u8; bytes_len];
                        for (slot, port) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&ports) {
                            *slot = port.to_le_bytes();
                        }
                        writable_slice(port_out, 8, &mut threads, &mut heap, &mut data)
                            .unwrap()
                            .copy_from_slice(&address.to_le_bytes());
                        writable_slice(count_out, 4, &mut threads, &mut heap, &mut data)
                            .unwrap()
                            .copy_from_slice(&(ports.len() as u32).to_le_bytes());
                        next_mmap_addr += bytes_len as u64 + 4096;
                        total_mmap_bytes += bytes_len;
                        data.push(MappedData {
                            address,
                            writable: true,
                            executable: false,
                            bytes,
                        });
                        0
                    }
                }
                "_thread_info" => {
                    let out = registers[2];
                    let count_out = registers[3];
                    let info = threads.iter().find(|thread| {
                        thread.mach_port == registers[0]
                            && !matches!(thread.state, ThreadState::Exited(_))
                    });
                    if let (Some(thread), 3) = (info, registers[1]) {
                        let capacity = u32_at(
                            guest_bytes_at(
                                count_out,
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .ok_or("Unmapped guest thread_info count.")?,
                            0,
                        )?;
                        let run_state = if matches!(thread.state, ThreadState::Runnable) {
                            1
                        } else {
                            3
                        };
                        let steps = thread.executed_steps;
                        let total_steps = threads
                            .iter()
                            .map(|thread| thread.executed_steps)
                            .sum::<u64>();
                        let cpu_share = (1000 * steps / total_steps.max(1)) as u32;
                        // Report virtual CPU time at one microsecond per interpreter step.
                        let basic = [
                            (steps / 1_000_000) as u32,
                            (steps % 1_000_000) as u32,
                            0,
                            0,
                            cpu_share,
                            1,
                            run_state,
                            0,
                            0,
                            0,
                        ];
                        if capacity < basic.len() as u32 {
                            4
                        } else {
                            let buffer = writable_slice(
                                out,
                                basic.len() * 4,
                                &mut threads,
                                &mut heap,
                                &mut data,
                            )
                            .ok_or("Unwritable guest thread_info result.")?;
                            for (word, value) in buffer.as_chunks_mut::<4>().0.iter_mut().zip(basic)
                            {
                                *word = value.to_le_bytes();
                            }
                            writable_slice(count_out, 4, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest thread_info count.")?
                                .copy_from_slice(&(basic.len() as u32).to_le_bytes());
                            0
                        }
                    } else {
                        4
                    }
                }
                "_task_info" => {
                    let out = registers[2];
                    let count_out = registers[3];
                    let flavor = registers[1];
                    let capacity = u32_at(
                        guest_bytes_at(count_out, readable_regions(&text, &threads, &heap, &data))
                            .ok_or("Unmapped guest task_info count.")?,
                        0,
                    )?;
                    let bytes_len = match (registers[0], flavor, capacity) {
                        (1, 20, 12..) => 48,  // MACH_TASK_BASIC_INFO
                        (1, 22, 42..) => 168, // TASK_VM_INFO revision 2
                        (1, 22, 38..) => 152,
                        (1, 22, 36..) => 144,
                        _ => 0,
                    };
                    if bytes_len == 0 {
                        4 // KERN_INVALID_ARGUMENT
                    } else {
                        let regions = readable_regions(&text, &threads, &heap, &data)
                            .filter(|(_, bytes)| !bytes.is_empty());
                        let (size, count, min_addr, max_addr) = regions.fold(
                            (0_u64, 0_u32, u64::MAX, 0_u64),
                            |(size, count, low, high), (start, bytes)| {
                                let end = start + bytes.len() as u64;
                                (
                                    size + bytes.len() as u64,
                                    count + 1,
                                    low.min(start),
                                    high.max(end),
                                )
                            },
                        );
                        let mut bytes = [0_u8; 168];
                        bytes[..8].copy_from_slice(&size.to_le_bytes());
                        if flavor == 20 {
                            bytes[8..16].copy_from_slice(&size.to_le_bytes());
                            bytes[16..24].copy_from_slice(&size.to_le_bytes());
                            bytes[40..44].copy_from_slice(&1_u32.to_le_bytes());
                        } else {
                            bytes[8..12].copy_from_slice(&count.to_le_bytes());
                            bytes[12..16].copy_from_slice(&4096_u32.to_le_bytes());
                            bytes[16..24].copy_from_slice(&size.to_le_bytes());
                            bytes[24..32].copy_from_slice(&size.to_le_bytes());
                            bytes[144..152].copy_from_slice(&size.to_le_bytes());
                            bytes[152..160].copy_from_slice(&min_addr.to_le_bytes());
                            bytes[160..168].copy_from_slice(&max_addr.to_le_bytes());
                        }
                        writable_slice(out, bytes_len, &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable guest task_info result.")?
                            .copy_from_slice(&bytes[..bytes_len]);
                        writable_slice(count_out, 4, &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable guest task_info count.")?
                            .copy_from_slice(&((bytes_len / 4) as u32).to_le_bytes());
                        0
                    }
                }
                "_IOServiceNameMatching" => {
                    let name = guest_string(registers[0])?.to_vec();
                    let value = intern_nsstring(&name, &mut object_strings, &mut data)?;
                    foundation.alloc(
                        SyntheticObjectKind::MutableDictionary {
                            entries: [(b"IONameMatch".to_vec(), value)].into(),
                        },
                        false,
                    )?
                }
                "_IOServiceGetMatchingServices" => {
                    let dictionary = registers[1];
                    let output = registers[2];
                    let valid = matches!(foundation.objects.get(&dictionary).map(|object| &object.kind),
                        Some(SyntheticObjectKind::MutableDictionary { entries }) if entries.contains_key(b"IONameMatch".as_slice()));
                    release_foundation_object(dictionary, &mut foundation, &mut heap)?;
                    if registers[0] != 0 || !valid {
                        0xe000_02c2 // kIOReturnBadArgument
                    } else {
                        let slot = writable_slice(output, 4, &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable IOKit matching iterator result.")?;
                        // The guest I/O registry has no attached hardware services.
                        slot.copy_from_slice(&next_io_iterator.to_le_bytes());
                        io_iterators.insert(next_io_iterator);
                        next_io_iterator = next_io_iterator
                            .checked_add(1)
                            .ok_or("Guest IOKit iterator overflow.")?;
                        0
                    }
                }
                "_IOIteratorNext" => 0,
                "_IOObjectRelease" => {
                    if io_iterators.remove(&(registers[0] as u32)) {
                        0
                    } else {
                        0xe000_02c2
                    }
                }
                "_IORegistryEntryCreateCFProperties" => 0xe000_02c2,
                "_pthread_mach_thread_np" => threads
                    .iter()
                    .find(|t| t.handle == registers[0])
                    .map_or(0, |t| t.mach_port),
                "_pthread_equal" => u64::from(registers[0] == registers[1]),
                "_pthread_mutex_lock" => {
                    let address = registers[0];
                    let sig =
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| u32_at(b, 0).ok());
                    if writable_slice(address, 8, &mut threads, &mut heap, &mut data).is_none() {
                        return Err(format!(
                            "Unmapped guest pthread synchronization object at {address:#x}."
                        ));
                    }
                    let recursive_hint = sig == Some(0x32aa_aba2);
                    if !sync.try_acquire_mutex(address, current_tid, recursive_hint)? {
                        threads[current_tid].state = ThreadState::BlockedOnMutex {
                            mutex: address,
                            return_pc: registers[30],
                        };
                        yield_to_next_thread!();
                        continue;
                    }
                    0
                }
                "_pthread_mutex_trylock" => {
                    let address = registers[0];
                    let sig =
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| u32_at(b, 0).ok());
                    let recursive_hint = sig == Some(0x32aa_aba2);
                    match sync.try_acquire_mutex(address, current_tid, recursive_hint) {
                        Ok(true) => 0,
                        _ => 16, // EBUSY
                    }
                }
                "_pthread_mutex_unlock" => {
                    let address = registers[0];
                    if writable_slice(address, 8, &mut threads, &mut heap, &mut data).is_none() {
                        return Err(format!(
                            "Unmapped guest pthread synchronization object at {address:#x}."
                        ));
                    }
                    sync.unlock_mutex(address, current_tid, &mut threads)?;
                    0
                }
                "_pthread_cond_wait"
                | "_pthread_cond_timedwait"
                | "_pthread_cond_timedwait_relative_np" => {
                    let cond = registers[0];
                    let mutex = registers[1];
                    sync.unlock_mutex(mutex, current_tid, &mut threads)?;
                    threads[current_tid].state = ThreadState::BlockedOnCond {
                        cond,
                        mutex,
                        return_pc: registers[30],
                    };
                    yield_to_next_thread!();
                    continue;
                }
                "_pthread_cond_signal" | "_pthread_cond_broadcast" => {
                    let address = registers[0];
                    if writable_slice(address, 8, &mut threads, &mut heap, &mut data).is_none() {
                        return Err(format!(
                            "Unmapped guest pthread synchronization object at {address:#x}."
                        ));
                    }
                    sync.wake_cond(address, name == "_pthread_cond_broadcast", &mut threads);
                    0
                }
                "_pthread_rwlock_init" | "_pthread_rwlock_destroy" => {
                    if name == "_pthread_rwlock_destroy" {
                        sync.rwlocks.remove(&registers[0]);
                    }
                    0
                }
                "_pthread_rwlock_rdlock" => {
                    let lock = sync.rwlocks.entry(registers[0]).or_default();
                    lock.readers += 1;
                    0
                }
                "_pthread_rwlock_wrlock" => {
                    let lock = sync.rwlocks.entry(registers[0]).or_default();
                    lock.writer = Some(current_tid);
                    0
                }
                "_pthread_rwlock_unlock" => {
                    if let Some(lock) = sync.rwlocks.get_mut(&registers[0]) {
                        if lock.writer == Some(current_tid) {
                            lock.writer = None;
                        } else if lock.readers > 0 {
                            lock.readers -= 1;
                        }
                    }
                    0
                }
                "_dispatch_semaphore_create" => {
                    sync.next_semaphore += 1;
                    let handle = GUEST_SEMAPHORE_BASE + sync.next_semaphore * 8;
                    sync.semaphores.insert(handle, registers[0] as i64);
                    handle
                }
                "_dispatch_semaphore_wait" => {
                    let sem = registers[0];
                    let timeout = registers[1];
                    let count = sync.semaphores.entry(sem).or_insert(0);
                    if *count > 0 {
                        *count -= 1;
                        0
                    } else if timeout == 0 {
                        // DISPATCH_TIME_NOW: non-blocking try-wait returns non-zero when unavailable.
                        1
                    } else {
                        threads[current_tid].state = ThreadState::BlockedOnSemaphore {
                            semaphore: sem,
                            return_pc: registers[30],
                        };
                        yield_to_next_thread!();
                        continue;
                    }
                }
                "_dispatch_semaphore_signal" => {
                    let sem = registers[0];
                    if let Some(waiter) = threads.iter_mut().find(|t| {
                        matches!(
                            t.state,
                            ThreadState::BlockedOnSemaphore { semaphore: s, .. } if s == sem
                        )
                    }) {
                        let ThreadState::BlockedOnSemaphore { return_pc, .. } = waiter.state else {
                            unreachable!();
                        };
                        waiter.registers[0] = 0;
                        waiter.pc = return_pc;
                        waiter.state = ThreadState::Runnable;
                        1
                    } else {
                        *sync.semaphores.entry(sem).or_insert(0) += 1;
                        0
                    }
                }
                "_dispatch_release" => 0,
                "_dispatch_time" => {
                    let when = registers[0];
                    let delta = registers[1] as i64;
                    if when == u64::MAX {
                        u64::MAX
                    } else {
                        let base = if when == 0 { guest_time_ns } else { when };
                        if delta >= 0 {
                            base.saturating_add(delta as u64).min(u64::MAX - 1)
                        } else {
                            base.saturating_sub(delta.unsigned_abs())
                        }
                    }
                }
                "_dispatch_get_global_queue" => synthetic_globals["__dispatch_main_q"],
                "_dispatch_queue_create" | "_dispatch_group_create" => {
                    sync.next_semaphore += 1;
                    GUEST_SEMAPHORE_BASE + sync.next_semaphore * 8
                }
                "_dispatch_data_create" => {
                    let src = registers[0];
                    let len = usize::try_from(registers[1])
                        .ok()
                        .filter(|&n| n <= 32 * 1024 * 1024)
                        .ok_or("dispatch_data_create length exceeds budget.")?;
                    let bytes = if len == 0 {
                        Vec::new()
                    } else {
                        guest_bytes_at(src, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| b.get(..len))
                            .ok_or("Unmapped dispatch_data_create buffer.")?
                            .to_vec()
                    };
                    allocate_foundation_data(&bytes, &mut foundation, &mut heap)?
                }
                "_dispatch_async"
                | "_dispatch_after"
                | "_dispatch_group_async"
                | "_dispatch_group_notify" => {
                    let (deadline, block) = match name.as_str() {
                        "_dispatch_after" => (registers[0], registers[2]),
                        "_dispatch_group_async" | "_dispatch_group_notify" => (0, registers[2]),
                        _ => (0, registers[1]),
                    };
                    if block != 0 {
                        let copied = if let Some(count) = block_references.get_mut(&block) {
                            *count = count
                                .checked_add(1)
                                .ok_or("Guest block reference count overflow.")?;
                            Some(block)
                        } else if pointer_imports
                            .get(&block)
                            .is_some_and(|s| s == "__NSConcreteGlobalBlock")
                        {
                            Some(block)
                        } else {
                            let memory = |address| {
                                guest_bytes_at(
                                    address,
                                    readable_regions(&text, &threads, &heap, &data),
                                )
                            };
                            let bytes = memory(block).ok_or("Unmapped guest dispatch block.")?;
                            let isa = u64_at(bytes, 0)?;
                            if isa == synthetic_globals["__NSConcreteGlobalBlock"] {
                                Some(block)
                            } else {
                                if isa != synthetic_globals["__NSConcreteStackBlock"] {
                                    return Err(format!(
                                        "Unsupported guest dispatch block class {isa:#x} at {block:#x}."
                                    ));
                                }
                                let flags = u32_at(bytes, 8)?;
                                let descriptor = memory(u64_at(bytes, 24)?)
                                    .ok_or("Unmapped guest block descriptor.")?;
                                let helper = if flags & BLOCK_HAS_COPY_DISPOSE != 0 {
                                    Some(u64_at(descriptor, 16)?)
                                } else {
                                    None
                                };
                                let size = usize::try_from(u64_at(descriptor, 8)?)
                                    .map_err(|_| "Guest block size overflow.")?;
                                let mut copy = bytes
                                    .get(..size)
                                    .filter(|b| b.len() >= 32)
                                    .ok_or("Invalid guest block size.")?
                                    .to_vec();
                                copy[..8].copy_from_slice(
                                    &synthetic_globals["__NSConcreteMallocBlock"].to_le_bytes(),
                                );
                                copy[8..12]
                                    .copy_from_slice(&(flags | BLOCK_NEEDS_FREE).to_le_bytes());
                                let address = heap.alloc(size, 16, false)?;
                                let offset = (address - heap.base()) as usize;
                                heap.bytes_mut()[offset..offset + size].copy_from_slice(&copy);
                                block_references.insert(address, 1);
                                if let Some(helper) = helper {
                                    block_helpers.entry(current_tid).or_default().push((
                                        registers[30],
                                        BlockHelperResult::DispatchAsync {
                                            block: address,
                                            deadline,
                                        },
                                    ));
                                    registers[0] = address;
                                    registers[1] = block;
                                    registers[30] = BLOCK_HELPER_RETURN;
                                    pc = helper;
                                    continue;
                                }
                                Some(address)
                            }
                        };
                        if let Some(copied_block) = copied {
                            dispatch_queue.push((deadline, copied_block));
                            if deadline <= guest_time_ns
                                && matches!(threads[0].state, ThreadState::BlockedOnRunLoop { .. })
                            {
                                threads[0].state = ThreadState::Runnable;
                            }
                        }
                    }
                    0
                }
                "___cxa_guard_acquire" | "___cxa_guard_release" | "___cxa_guard_abort" => {
                    let address = registers[0];
                    let guard = data
                        .iter_mut()
                        .find_map(|segment| {
                            if !segment.writable {
                                return None;
                            }
                            let offset =
                                guest_offset(address, segment.address, segment.bytes.len(), 8)?;
                            Some(&mut segment.bytes[offset..offset + 8])
                        })
                        .ok_or_else(|| {
                            format!("Invalid C++ initialization guard at {address:#x}.")
                        })?;
                    match name.as_str() {
                        "___cxa_guard_acquire" if guard[0] != 0 => 0,
                        "___cxa_guard_acquire" if guard[1] == 0 => {
                            guard[1] = 1;
                            1
                        }
                        "___cxa_guard_acquire" => {
                            return Err("Recursive C++ static initialization.".into());
                        }
                        "___cxa_guard_release" => {
                            guard[0] = 1;
                            guard[1] = 0;
                            0
                        }
                        _ => {
                            guard[1] = 0;
                            0
                        }
                    }
                }
                "_qsort" => {
                    let base = registers[0];
                    let nel = usize::try_from(registers[1]).unwrap_or(0);
                    let width = usize::try_from(registers[2]).unwrap_or(0);
                    let compar = registers[3];
                    if let Some((frame, (arg_a, arg_b))) =
                        QsortFrame::start(base, nel, width, compar, registers[30])
                    {
                        threads[current_tid].qsort_frames.push(frame);
                        registers[0] = arg_a;
                        registers[1] = arg_b;
                        registers[30] = QSORT_COMPARE_RETURN;
                        pc = compar;
                        continue;
                    }
                    0
                }
                "_memcmp" => {
                    let count = usize::try_from(registers[2])
                        .ok()
                        .filter(|c| *c <= 1_048_576)
                        .ok_or("Guest memcmp exceeds per-call memory budget.")?;
                    if count == 0 {
                        0
                    } else {
                        let a = guest_bytes_at(
                            registers[0],
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..count))
                        .ok_or_else(|| {
                            format!(
                                "Guest memcmp reads outside mapped memory at {:#x}.",
                                registers[0]
                            )
                        })?;
                        let b = guest_bytes_at(
                            registers[1],
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..count))
                        .ok_or_else(|| {
                            format!(
                                "Guest memcmp reads outside mapped memory at {:#x}.",
                                registers[1]
                            )
                        })?;
                        let diff = a
                            .iter()
                            .zip(b.iter())
                            .find_map(|(&x, &y)| (x != y).then(|| i32::from(x) - i32::from(y)))
                            .unwrap_or(0);
                        u64::from(diff as u32)
                    }
                }
                "_memchr" => {
                    let needle = registers[1] as u8;
                    let count = usize::try_from(registers[2])
                        .ok()
                        .filter(|c| *c <= 1_048_576)
                        .ok_or("Guest memchr exceeds per-call memory budget.")?;
                    if count == 0 {
                        0
                    } else {
                        let bytes = guest_bytes_at(
                            registers[0],
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..count))
                        .ok_or_else(|| {
                            format!(
                                "Guest memchr reads outside mapped memory at {:#x}.",
                                registers[0]
                            )
                        })?;
                        bytes
                            .iter()
                            .position(|&byte| byte == needle)
                            .map_or(0, |idx| registers[0] + idx as u64)
                    }
                }
                "_strcmp" | "_strncmp" => {
                    let max_len = if name == "_strncmp" {
                        usize::try_from(registers[2]).unwrap_or(usize::MAX)
                    } else {
                        usize::MAX
                    };
                    if max_len == 0 {
                        0
                    } else {
                        let a = guest_string(registers[0])?;
                        let b = guest_string(registers[1])?;
                        let lim = max_len.min(a.len().max(b.len()) + 1);
                        let mut diff = 0_i32;
                        for idx in 0..lim {
                            let ca = a.get(idx).copied().unwrap_or(0);
                            let cb = b.get(idx).copied().unwrap_or(0);
                            if ca != cb {
                                diff = i32::from(ca) - i32::from(cb);
                                break;
                            }
                            if ca == 0 {
                                break;
                            }
                        }
                        u64::from(diff as u32)
                    }
                }
                "_strtok_r" => {
                    let s_arg = registers[0];
                    let delim = guest_string(registers[1])?.to_vec();
                    let save_ptr = registers[2];
                    let start = if s_arg != 0 {
                        s_arg
                    } else {
                        guest_bytes_at(save_ptr, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| u64_at(b, 0).ok())
                            .unwrap_or(0)
                    };
                    if start == 0 {
                        0
                    } else {
                        let bytes = guest_string(start)?.to_vec();
                        let mut i = 0;
                        while i < bytes.len() && delim.contains(&bytes[i]) {
                            i += 1;
                        }
                        if i >= bytes.len() {
                            if let Some(slot) =
                                writable_slice(save_ptr, 8, &mut threads, &mut heap, &mut data)
                            {
                                slot.copy_from_slice(&0_u64.to_le_bytes());
                            }
                            0
                        } else {
                            let tok_start = start + i as u64;
                            let mut j = i;
                            while j < bytes.len() && !delim.contains(&bytes[j]) {
                                j += 1;
                            }
                            let next_save = if j < bytes.len() {
                                if let Some(slot) = writable_slice(
                                    start + j as u64,
                                    1,
                                    &mut threads,
                                    &mut heap,
                                    &mut data,
                                ) {
                                    slot[0] = 0;
                                }
                                start + j as u64 + 1
                            } else {
                                0
                            };
                            if let Some(slot) =
                                writable_slice(save_ptr, 8, &mut threads, &mut heap, &mut data)
                            {
                                slot.copy_from_slice(&next_save.to_le_bytes());
                            }
                            tok_start
                        }
                    }
                }
                "_strchr" | "_strrchr" => {
                    let needle = registers[1] as u8;
                    let s = guest_string(registers[0])?;
                    if needle == 0 {
                        registers[0] + s.len() as u64
                    } else if name == "_strchr" {
                        s.iter()
                            .position(|&b| b == needle)
                            .map_or(0, |i| registers[0] + i as u64)
                    } else {
                        s.iter()
                            .rposition(|&b| b == needle)
                            .map_or(0, |i| registers[0] + i as u64)
                    }
                }
                "_strstr" => {
                    let hay = guest_string(registers[0])?;
                    let needle = guest_string(registers[1])?;
                    if needle.is_empty() {
                        registers[0]
                    } else {
                        hay.windows(needle.len())
                            .position(|w| w == needle)
                            .map_or(0, |i| registers[0] + i as u64)
                    }
                }
                "_strnlen" => {
                    let limit = usize::try_from(registers[1]).unwrap_or(4096).min(4096);
                    let bytes = guest_bytes_at(
                        registers[0],
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .ok_or_else(|| format!("Invalid guest string pointer {:#x}.", registers[0]))?;
                    bytes
                        .iter()
                        .take(limit)
                        .position(|&b| b == 0)
                        .unwrap_or(limit.min(bytes.len())) as u64
                }
                "____mb_cur_max_l" => 1,
                "___tolower" | "___toupper" => {
                    let character = registers[0] as u32;
                    let mapped = match u8::try_from(character) {
                        Ok(byte) if name == "___tolower" => u32::from(byte.to_ascii_lowercase()),
                        Ok(byte) => u32::from(byte.to_ascii_uppercase()),
                        Err(_) => character,
                    };
                    u64::from(mapped)
                }
                "___maskrune_l" => {
                    let character = registers[0] as u32;
                    if character >= 256 {
                        0
                    } else {
                        let slot = GUEST_DEFAULT_RUNE_LOCALE + 60 + u64::from(character) * 4;
                        let flags =
                            guest_bytes_at(slot, readable_regions(&text, &threads, &heap, &data))
                                .ok_or("Unmapped C locale rune table.")?;
                        u64::from(u32_at(flags, 0)? & registers[1] as u32)
                    }
                }
                "_newlocale" => 1,
                "_freelocale" => 0,
                "_mbtowc_l" => {
                    let pwc = registers[0];
                    let s = registers[1];
                    let n = registers[2];
                    if s == 0 {
                        0 // C locale has no shift state
                    } else if n == 0 {
                        u64::MAX
                    } else {
                        let b = guest_bytes_at(s, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| bytes.first().copied())
                            .ok_or_else(|| {
                                format!("mbtowc_l reads outside mapped memory at {s:#x}.")
                            })?;
                        if pwc != 0 {
                            writable_slice(pwc, 4, &mut threads, &mut heap, &mut data)
                                .ok_or_else(|| {
                                    format!("mbtowc_l writes outside writable memory at {pwc:#x}.")
                                })?
                                .copy_from_slice(&u32::from(b).to_le_bytes());
                        }
                        u64::from(b != 0)
                    }
                }
                "_wcslen" => {
                    let s = registers[0];
                    let bytes = guest_bytes_at(s, readable_regions(&text, &threads, &heap, &data))
                        .ok_or_else(|| format!("Invalid guest wchar_t string pointer {s:#x}."))?;
                    let mut len = 0_u64;
                    while (len as usize) * 4 + 4 <= bytes.len() && len < 4096 {
                        if u32_at(bytes, (len as usize) * 4)? == 0 {
                            break;
                        }
                        len += 1;
                    }
                    len
                }
                "_snprintf_l" => {
                    let dst = registers[0];
                    let size = usize::try_from(registers[1]).unwrap_or(0).min(1_048_576);
                    let fmt = guest_string(registers[3])?.to_vec();
                    let formatted = format_c_printf(&fmt, sp, |addr| {
                        guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                    });
                    if size > 0 && dst != 0 {
                        let copy_len = formatted.len().min(size - 1);
                        let out =
                            writable_slice(dst, copy_len + 1, &mut threads, &mut heap, &mut data)
                                .ok_or_else(|| {
                                format!("snprintf_l writes outside writable memory at {dst:#x}.")
                            })?;
                        out[..copy_len].copy_from_slice(&formatted[..copy_len]);
                        out[copy_len] = 0;
                    }
                    formatted.len() as u64
                }
                "_asprintf_l" => {
                    let out_ptr = registers[0];
                    let fmt = guest_string(registers[2])?.to_vec();
                    let formatted = format_c_printf(&fmt, sp, |addr| {
                        guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                    });
                    let buf = heap.alloc(formatted.len() + 1, 16, true)?;
                    let dst = writable_slice(
                        buf,
                        formatted.len() + 1,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or("Guest asprintf_l heap write failed.")?;
                    dst[..formatted.len()].copy_from_slice(&formatted);
                    dst[formatted.len()] = 0;
                    writable_slice(out_ptr, 8, &mut threads, &mut heap, &mut data)
                        .ok_or("Guest asprintf_l output pointer unwritable.")?
                        .copy_from_slice(&buf.to_le_bytes());
                    formatted.len() as u64
                }
                "_snprintf" | "_vsnprintf" => {
                    let dst = registers[0];
                    let size = usize::try_from(registers[1]).unwrap_or(0).min(1_048_576);
                    let fmt = guest_string(registers[2])?.to_vec();
                    let args_base = if name == "_vsnprintf" {
                        registers[3]
                    } else {
                        sp
                    };
                    let formatted = format_c_printf(&fmt, args_base, |addr| {
                        guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                    });
                    if size > 0 && dst != 0 {
                        let copy_len = formatted.len().min(size - 1);
                        let out =
                            writable_slice(dst, copy_len + 1, &mut threads, &mut heap, &mut data)
                                .ok_or_else(|| {
                                format!("{name} writes outside writable memory at {dst:#x}.")
                            })?;
                        out[..copy_len].copy_from_slice(&formatted[..copy_len]);
                        out[copy_len] = 0;
                    }
                    formatted.len() as u64
                }
                "_sprintf" | "_vsprintf" => {
                    let dst = registers[0];
                    let fmt = guest_string(registers[1])?.to_vec();
                    let args_base = if name == "_vsprintf" {
                        registers[2]
                    } else {
                        sp
                    };
                    let formatted = format_c_printf(&fmt, args_base, |addr| {
                        guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                    });
                    let out = writable_slice(
                        dst,
                        formatted.len() + 1,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or_else(|| format!("{name} writes outside writable memory at {dst:#x}."))?;
                    out[..formatted.len()].copy_from_slice(&formatted);
                    out[formatted.len()] = 0;
                    formatted.len() as u64
                }
                "_vasprintf" | "_asprintf" => {
                    let out_ptr = registers[0];
                    let fmt = guest_string(registers[1])?.to_vec();
                    let args_base = if name == "_vasprintf" {
                        registers[2]
                    } else {
                        sp
                    };
                    let formatted = format_c_printf(&fmt, args_base, |addr| {
                        guest_bytes_at(addr, readable_regions(&text, &threads, &heap, &data))
                    });
                    let buf = heap.alloc(formatted.len() + 1, 16, true)?;
                    let dst = writable_slice(
                        buf,
                        formatted.len() + 1,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or("Guest asprintf heap write failed.")?;
                    dst[..formatted.len()].copy_from_slice(&formatted);
                    dst[formatted.len()] = 0;
                    writable_slice(out_ptr, 8, &mut threads, &mut heap, &mut data)
                        .ok_or("Guest asprintf output pointer unwritable.")?
                        .copy_from_slice(&buf.to_le_bytes());
                    formatted.len() as u64
                }
                "_strtol" | "_strtoll" | "_strtoll_l" | "_strtoul" | "_strtoull"
                | "_strtoull_l" | "_atoi" => {
                    let raw = guest_string(registers[0])?.to_vec();
                    let s = String::from_utf8_lossy(&raw);
                    let trimmed_start = s.len() - s.trim_start().len();
                    let slice = &s[trimmed_start..];
                    let radix_arg = if name == "_atoi" {
                        10
                    } else {
                        registers[2] as i32
                    };
                    let (neg, rest) = if let Some(r) = slice.strip_prefix('-') {
                        (true, r)
                    } else if let Some(r) = slice.strip_prefix('+') {
                        (false, r)
                    } else {
                        (false, slice)
                    };
                    let (radix, digits_str) = if radix_arg == 0 {
                        if let Some(r) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X"))
                        {
                            (16_u32, r)
                        } else if rest.starts_with('0') {
                            (8_u32, rest)
                        } else {
                            (10_u32, rest)
                        }
                    } else if radix_arg == 16 {
                        (
                            16_u32,
                            rest.strip_prefix("0x")
                                .or_else(|| rest.strip_prefix("0X"))
                                .unwrap_or(rest),
                        )
                    } else {
                        ((radix_arg.clamp(2, 36)) as u32, rest)
                    };
                    let digit_len = digits_str
                        .bytes()
                        .take_while(|&b| (b as char).is_digit(radix))
                        .count();
                    let mag = u64::from_str_radix(&digits_str[..digit_len], radix).unwrap_or(0);
                    let val = if neg { mag.wrapping_neg() } else { mag };
                    if name != "_atoi" && registers[1] != 0 {
                        let consumed = if digit_len == 0 {
                            0
                        } else {
                            (digits_str.as_ptr() as usize - s.as_ptr() as usize) + digit_len
                        };
                        let end_ptr = registers[0] + consumed as u64;
                        if let Some(slot) =
                            writable_slice(registers[1], 8, &mut threads, &mut heap, &mut data)
                        {
                            slot.copy_from_slice(&end_ptr.to_le_bytes());
                        }
                    }
                    val
                }
                "_strncpy" => {
                    let dst = registers[0];
                    let src = guest_string(registers[1])?.to_vec();
                    let n = usize::try_from(registers[2]).unwrap_or(0).min(1_048_576);
                    if n > 0 {
                        let out = writable_slice(dst, n, &mut threads, &mut heap, &mut data)
                            .ok_or_else(|| {
                                format!("strncpy writes outside writable memory at {dst:#x}.")
                            })?;
                        let copy_len = src.len().min(n);
                        out[..copy_len].copy_from_slice(&src[..copy_len]);
                        out[copy_len..n].fill(0);
                    }
                    dst
                }
                "_strcpy" => {
                    let dst = registers[0];
                    let src = guest_string(registers[1])?.to_vec();
                    let out =
                        writable_slice(dst, src.len() + 1, &mut threads, &mut heap, &mut data)
                            .ok_or_else(|| {
                                format!("strcpy writes outside writable memory at {dst:#x}.")
                            })?;
                    out[..src.len()].copy_from_slice(&src);
                    out[src.len()] = 0;
                    dst
                }
                "_strlcpy" => {
                    let dst = registers[0];
                    let src = guest_string(registers[1])?.to_vec();
                    let size = usize::try_from(registers[2]).unwrap_or(0).min(1_048_576);
                    if size > 0 {
                        let copy_len = src.len().min(size - 1);
                        let out =
                            writable_slice(dst, copy_len + 1, &mut threads, &mut heap, &mut data)
                                .ok_or_else(|| {
                                format!("strlcpy writes outside writable memory at {dst:#x}.")
                            })?;
                        out[..copy_len].copy_from_slice(&src[..copy_len]);
                        out[copy_len] = 0;
                    }
                    src.len() as u64
                }
                "_strcasecmp" | "_strncasecmp" => {
                    let max_len = if name == "_strncasecmp" {
                        usize::try_from(registers[2]).unwrap_or(usize::MAX)
                    } else {
                        usize::MAX
                    };
                    if max_len == 0 {
                        0
                    } else {
                        let a = guest_string(registers[0])?;
                        let b = guest_string(registers[1])?;
                        let lim = max_len.min(a.len().max(b.len()) + 1);
                        let mut diff = 0_i32;
                        for idx in 0..lim {
                            let ca = a.get(idx).copied().unwrap_or(0).to_ascii_lowercase();
                            let cb = b.get(idx).copied().unwrap_or(0).to_ascii_lowercase();
                            if ca != cb {
                                diff = i32::from(ca) - i32::from(cb);
                                break;
                            }
                            if ca == 0 {
                                break;
                            }
                        }
                        u64::from(diff as u32)
                    }
                }
                "_strdup" => {
                    let bytes = guest_string(registers[0])?.to_vec();
                    let ptr = heap.alloc(bytes.len() + 1, 16, true)?;
                    let dst =
                        writable_slice(ptr, bytes.len() + 1, &mut threads, &mut heap, &mut data)
                            .ok_or("Guest strdup heap write failed.")?;
                    dst[..bytes.len()].copy_from_slice(&bytes);
                    dst[bytes.len()] = 0;
                    ptr
                }
                "_strlen" => {
                    let mut cursor = registers[0];
                    let mut total = 0_usize;
                    let limit = 4 * 1024 * 1024;
                    loop {
                        let chunk = guest_bytes_at(
                            cursor,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .ok_or_else(|| {
                            let caller = guest_bytes_at(
                                registers[29],
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .and_then(|frame| u64_at(frame, 8).ok());
                            format!(
                                "Guest strlen called from {:#x} (saved caller {caller:#x?}): Invalid guest string pointer {cursor:#x}.",
                                registers[30]
                            )
                        })?;
                        let scan = chunk.len().min(limit - total);
                        if let Some(pos) = chunk[..scan].iter().position(|&b| b == 0) {
                            total += pos;
                            break;
                        }
                        total += scan;
                        if total >= limit {
                            return Err(format!(
                                "Guest strlen called from {:#x}: Unterminated guest string at {:#x}.",
                                registers[30], registers[0]
                            ));
                        }
                        cursor = cursor.checked_add(scan as u64).ok_or_else(|| {
                            format!("Guest strlen address overflow at {cursor:#x}.")
                        })?;
                    }
                    total as u64
                }
                "_malloc" => {
                    let size =
                        usize::try_from(registers[0]).map_err(|_| "Guest malloc size overflow.")?;
                    heap.alloc(size, 16, false)?
                }
                "_calloc" => {
                    let count = usize::try_from(registers[0])
                        .map_err(|_| "Guest calloc count overflow.")?;
                    let size = usize::try_from(registers[1])
                        .map_err(|_| "Guest calloc element size overflow.")?;
                    let total = count
                        .checked_mul(size)
                        .ok_or("Guest calloc size overflow.")?;
                    heap.alloc(total, 16, true)?
                }
                "_realloc" => {
                    let size = usize::try_from(registers[1])
                        .map_err(|_| "Guest realloc size overflow.")?;
                    heap.realloc(registers[0], size)?
                }
                "_free" => {
                    heap.free(registers[0])?;
                    0
                }
                "_malloc_size" => heap.size(registers[0]) as u64,
                "_posix_memalign" => {
                    let align = usize::try_from(registers[1])
                        .map_err(|_| "Guest posix_memalign alignment overflow.")?;
                    let size = usize::try_from(registers[2])
                        .map_err(|_| "Guest posix_memalign size overflow.")?;
                    if !align.is_power_of_two() || align < 8 {
                        22 // EINVAL
                    } else {
                        let ptr = heap.alloc(size, align, false)?;
                        let slot = writable_slice(
                            registers[0],
                            8,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )
                        .ok_or_else(|| {
                            format!(
                                "Guest posix_memalign output outside writable memory at {:#x}.",
                                registers[0]
                            )
                        })?;
                        slot.copy_from_slice(&ptr.to_le_bytes());
                        0
                    }
                }
                "___error" => {
                    if let Some(&addr) = thread_errno_addrs.get(&current_tid) {
                        addr
                    } else {
                        let addr = heap.alloc(16, 16, true)?;
                        thread_errno_addrs.insert(current_tid, addr);
                        addr
                    }
                }
                "_open" | "_openat" => {
                    let (dir_fd, path_ptr) = if name == "_open" {
                        (-2_i32, registers[0])
                    } else {
                        (registers[0] as i32, registers[1])
                    };
                    let path_bytes = guest_string(path_ptr)?;
                    let path_str = String::from_utf8_lossy(path_bytes);
                    match vfs.open_at(dir_fd, &path_str, app_bundle_dir.as_deref()) {
                        Ok(fd) => fd as u64,
                        Err(err) => {
                            let errno_addr =
                                if let Some(&addr) = thread_errno_addrs.get(&current_tid) {
                                    addr
                                } else {
                                    let addr = heap.alloc(16, 16, true)?;
                                    thread_errno_addrs.insert(current_tid, addr);
                                    addr
                                };
                            if let Some(slot) =
                                writable_slice(errno_addr, 4, &mut threads, &mut heap, &mut data)
                            {
                                slot.copy_from_slice(&err.to_le_bytes());
                            }
                            u64::MAX
                        }
                    }
                }
                "_close" => {
                    vfs.close_fd(registers[0] as i32);
                    0
                }
                "_pipe" => {
                    let (r, w) = vfs.alloc_pipe();
                    let slot = writable_slice(registers[0], 8, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!(
                                "pipe writes outside writable memory at {:#x}.",
                                registers[0]
                            )
                        })?;
                    slot[0..4].copy_from_slice(&r.to_le_bytes());
                    slot[4..8].copy_from_slice(&w.to_le_bytes());
                    0
                }
                "_kqueue" => vfs.alloc_kqueue() as u64,
                "_kevent" => {
                    let queue = registers[0] as i32;
                    let changes = registers[2] as i32;
                    let limit = registers[4] as i32;
                    let mut error: i32 = 0;
                    if !(0..=4096).contains(&changes) || !(0..=4096).contains(&limit) {
                        error = 22;
                    } else if !matches!(vfs.extra_fds.get(&queue), Some(GuestFdKind::Kqueue(_))) {
                        error = 9;
                    } else if changes > 0 {
                        let list = guest_bytes_at(
                            registers[1],
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|bytes| bytes.get(..changes as usize * KEVENT_BYTES))
                        .ok_or("Unmapped guest kevent changelist.")?;
                        for change in list.as_chunks::<KEVENT_BYTES>().0 {
                            if let Err(code) = vfs.update_kqueue(queue, change) {
                                error = code;
                                break;
                            }
                        }
                    }
                    if error != 0 {
                        threads[current_tid].kevent_deadline = None;
                        let location = if let Some(&location) = thread_errno_addrs.get(&current_tid)
                        {
                            location
                        } else {
                            let location = heap.alloc(16, 16, true)?;
                            thread_errno_addrs.insert(current_tid, location);
                            location
                        };
                        writable_slice(location, 4, &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable guest errno.")?
                            .copy_from_slice(&error.to_le_bytes());
                        u64::MAX
                    } else if limit == 0 {
                        0
                    } else {
                        let events: Vec<_> = vfs
                            .kqueue_read_events(queue)
                            .map_err(|_| "Unmapped guest kqueue.")?
                            .take(limit as usize)
                            .collect();
                        if events.is_empty() {
                            let deadline = match threads[current_tid].kevent_deadline {
                                Some(deadline) => Some(deadline),
                                None if registers[5] == 0 => None,
                                None => {
                                    let timeout = guest_bytes_at(
                                        registers[5],
                                        readable_regions(&text, &threads, &heap, &data),
                                    )
                                    .ok_or("Unmapped guest kevent timeout.")?;
                                    let seconds = u64_at(timeout, 0)?;
                                    let nanoseconds = u64_at(timeout, 8)?;
                                    if seconds > i64::MAX as u64 || nanoseconds >= 1_000_000_000 {
                                        return Err("Invalid guest kevent timeout.".into());
                                    }
                                    Some(
                                        guest_time_ns
                                            .saturating_add(seconds.saturating_mul(1_000_000_000))
                                            .saturating_add(nanoseconds),
                                    )
                                }
                            };
                            if deadline.is_none_or(|deadline| deadline > guest_time_ns) {
                                threads[current_tid].kevent_deadline = deadline;
                                threads[current_tid].state = ThreadState::BlockedOnKqueue { queue };
                                registers[2] = 0; // Changes have already been applied.
                                yield_to_next_thread!();
                                continue;
                            }
                        } else {
                            let bytes = writable_slice(
                                registers[3],
                                events.len() * KEVENT_BYTES,
                                &mut threads,
                                &mut heap,
                                &mut data,
                            )
                            .ok_or("Unwritable guest kevent result.")?;
                            bytes.copy_from_slice(events.as_flattened());
                        }
                        threads[current_tid].kevent_deadline = None;
                        events.len() as u64
                    }
                }
                "_write" => {
                    let fd = registers[0] as i32;
                    let buf_ptr = registers[1];
                    let count = usize::try_from(registers[2]).unwrap_or(0).min(1_048_576);
                    if fd == 1 || fd == 2 {
                        if trace_flutter && count > 0
                            && let Some(bytes) = guest_bytes_at(
                                buf_ptr,
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            && let Some(slice) = bytes.get(..count)
                        {
                            eprint!("[guest-fd{fd}] {}", String::from_utf8_lossy(slice));
                        }
                        count as u64
                    } else if let Some(GuestFdKind::PipeWrite(pipe_id)) = vfs.extra_fds.get(&fd) {
                        let pipe_id = *pipe_id;
                        if count > 0 {
                            let bytes = guest_bytes_at(
                                buf_ptr,
                                readable_regions(&text, &threads, &heap, &data),
                            )
                            .and_then(|b| b.get(..count))
                            .ok_or_else(|| {
                                format!("write reads outside mapped memory at {buf_ptr:#x}.")
                            })?
                            .to_vec();
                            vfs.pipes[pipe_id].extend(bytes);
                        }
                        count as u64
                    } else {
                        u64::MAX
                    }
                }
                "_getaddrinfo" => {
                    let node_ptr = registers[0];
                    let service_ptr = registers[1];
                    let hints_ptr = registers[2];
                    let res_ptr = registers[3];
                    let (mut req_family, mut req_socktype, mut req_protocol) = (0_i32, 0_i32, 0_i32);
                    if hints_ptr != 0 {
                        let hints = guest_bytes_at(
                            hints_ptr,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..48))
                        .ok_or("Unmapped getaddrinfo hints.")?;
                        req_family = i32::from_le_bytes(hints[4..8].try_into().unwrap());
                        req_socktype = i32::from_le_bytes(hints[8..12].try_into().unwrap());
                        req_protocol = i32::from_le_bytes(hints[12..16].try_into().unwrap());
                    }
                    let port: u16 = if service_ptr == 0 {
                        0
                    } else {
                        let svc = std::str::from_utf8(guest_string(service_ptr)?)
                            .unwrap_or("")
                            .trim();
                        if svc.is_empty() {
                            0
                        } else if let Ok(p) = svc.parse::<u16>() {
                            p
                        } else if svc.eq_ignore_ascii_case("http") {
                            80
                        } else if svc.eq_ignore_ascii_case("https") {
                            443
                        } else {
                            0
                        }
                    };
                    let node = if node_ptr == 0 {
                        String::new()
                    } else {
                        String::from_utf8_lossy(guest_string(node_ptr)?)
                            .trim()
                            .to_owned()
                    };
                    let mut sockaddrs: Vec<(i32, Vec<u8>)> = Vec::new();
                    let make_v4 = |ip: std::net::Ipv4Addr| {
                        let mut sa = vec![0_u8; 16];
                        sa[0] = 16;
                        sa[1] = simulator_darwin::AF_INET as u8;
                        sa[2..4].copy_from_slice(&port.to_be_bytes());
                        sa[4..8].copy_from_slice(&ip.octets());
                        (simulator_darwin::AF_INET, sa)
                    };
                    let make_v6 = |ip: std::net::Ipv6Addr| {
                        let mut sa = vec![0_u8; 28];
                        sa[0] = 28;
                        sa[1] = simulator_darwin::AF_INET6 as u8;
                        sa[2..4].copy_from_slice(&port.to_be_bytes());
                        sa[8..24].copy_from_slice(&ip.octets());
                        (simulator_darwin::AF_INET6, sa)
                    };
                    if let Ok(ip4) = node.parse::<std::net::Ipv4Addr>() {
                        if req_family == 0 || req_family == simulator_darwin::AF_INET {
                            sockaddrs.push(make_v4(ip4));
                        }
                    } else if let Ok(ip6) = node.parse::<std::net::Ipv6Addr>() {
                        if req_family == 0 || req_family == simulator_darwin::AF_INET6 {
                            sockaddrs.push(make_v6(ip6));
                        }
                    } else if node.is_empty() || node.eq_ignore_ascii_case("localhost") {
                        if req_family == 0 || req_family == simulator_darwin::AF_INET {
                            sockaddrs.push(make_v4(std::net::Ipv4Addr::LOCALHOST));
                        }
                        if req_family == 0 || req_family == simulator_darwin::AF_INET6 {
                            sockaddrs.push(make_v6(std::net::Ipv6Addr::LOCALHOST));
                        }
                    }
                    if sockaddrs.is_empty() {
                        8 // EAI_NONAME
                    } else {
                        let socktype = if req_socktype == 0 { 1 } else { req_socktype };
                        let protocol = if req_protocol == 0 {
                            if socktype == 2 { 17 } else { 6 }
                        } else {
                            req_protocol
                        };
                        let mut head = 0_u64;
                        for (family, sa) in sockaddrs.into_iter().rev() {
                            let sa_ptr = heap.alloc(sa.len(), 8, true)?;
                            writable_slice(sa_ptr, sa.len(), &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest sockaddr.")?
                                .copy_from_slice(&sa);
                            let ai_ptr = heap.alloc(48, 8, true)?;
                            let mut ai = [0_u8; 48];
                            ai[4..8].copy_from_slice(&family.to_le_bytes());
                            ai[8..12].copy_from_slice(&socktype.to_le_bytes());
                            ai[12..16].copy_from_slice(&protocol.to_le_bytes());
                            ai[16..20].copy_from_slice(&(sa.len() as u32).to_le_bytes());
                            ai[32..40].copy_from_slice(&sa_ptr.to_le_bytes());
                            ai[40..48].copy_from_slice(&head.to_le_bytes());
                            writable_slice(ai_ptr, 48, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest addrinfo.")?
                                .copy_from_slice(&ai);
                            head = ai_ptr;
                        }
                        if res_ptr != 0 {
                            writable_slice(res_ptr, 8, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest getaddrinfo res.")?
                                .copy_from_slice(&head.to_le_bytes());
                        }
                        0
                    }
                }
                "_freeaddrinfo" => {
                    let mut cursor = registers[0];
                    for _ in 0..64 {
                        if cursor == 0 {
                            break;
                        }
                        let Some(bytes) = guest_bytes_at(
                            cursor,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..48)) else {
                            break;
                        };
                        let canon = u64_at(bytes, 24)?;
                        let sa = u64_at(bytes, 32)?;
                        let next = u64_at(bytes, 40)?;
                        if canon != 0 {
                            let _ = heap.free(canon);
                        }
                        if sa != 0 {
                            let _ = heap.free(sa);
                        }
                        let _ = heap.free(cursor);
                        cursor = next;
                    }
                    0
                }
                "_gai_strerror" => {
                    let msg: &[u8] = match registers[0] as i32 {
                        0 => b"no error\0",
                        8 => b"nodename nor servname provided, or not known\0",
                        _ => b"address lookup error\0",
                    };
                    let ptr = heap.alloc(msg.len(), 8, true)?;
                    writable_slice(ptr, msg.len(), &mut threads, &mut heap, &mut data)
                        .ok_or("Unwritable gai_strerror buffer.")?
                        .copy_from_slice(msg);
                    ptr
                }
                "_getnameinfo" => {
                    let sa_ptr = registers[0];
                    let sa_len = registers[1] as usize;
                    let host_ptr = registers[2];
                    let host_len = registers[3] as usize;
                    let serv_ptr = registers[4];
                    let serv_len = registers[5] as usize;
                    let sa = guest_bytes_at(sa_ptr, readable_regions(&text, &threads, &heap, &data))
                        .and_then(|b| b.get(..sa_len))
                        .ok_or("Unmapped getnameinfo sockaddr.")?;
                    let (ip_str, port) = if sa.len() >= 16 && sa[1] as i32 == simulator_darwin::AF_INET {
                        let ip = std::net::Ipv4Addr::new(sa[4], sa[5], sa[6], sa[7]);
                        let port = u16::from_be_bytes([sa[2], sa[3]]);
                        (ip.to_string(), port)
                    } else if sa.len() >= 28 && sa[1] as i32 == simulator_darwin::AF_INET6 {
                        let octets: [u8; 16] = sa[8..24].try_into().unwrap();
                        let ip = std::net::Ipv6Addr::from(octets);
                        let port = u16::from_be_bytes([sa[2], sa[3]]);
                        (ip.to_string(), port)
                    } else {
                        (String::new(), 0)
                    };
                    if ip_str.is_empty() {
                        4 // EAI_FAIL
                    } else {
                        if host_ptr != 0 && host_len > 0 {
                            let bytes = ip_str.as_bytes();
                            let copy_len = bytes.len().min(host_len - 1);
                            let dst = writable_slice(
                                host_ptr,
                                copy_len + 1,
                                &mut threads,
                                &mut heap,
                                &mut data,
                            )
                            .ok_or("Unwritable getnameinfo host buffer.")?;
                            dst[..copy_len].copy_from_slice(&bytes[..copy_len]);
                            dst[copy_len] = 0;
                        }
                        if serv_ptr != 0 && serv_len > 0 {
                            let port_str = port.to_string();
                            let bytes = port_str.as_bytes();
                            let copy_len = bytes.len().min(serv_len - 1);
                            let dst = writable_slice(
                                serv_ptr,
                                copy_len + 1,
                                &mut threads,
                                &mut heap,
                                &mut data,
                            )
                            .ok_or("Unwritable getnameinfo serv buffer.")?;
                            dst[..copy_len].copy_from_slice(&bytes[..copy_len]);
                            dst[copy_len] = 0;
                        }
                        0
                    }
                }
                "_gethostname" => {
                    let name_ptr = registers[0];
                    let cap = registers[1] as usize;
                    let host = b"ycode-ios-sim";
                    if name_ptr != 0 && cap > 0 {
                        let copy_len = host.len().min(cap - 1);
                        let dst = writable_slice(
                            name_ptr,
                            copy_len + 1,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )
                        .ok_or("Unwritable gethostname buffer.")?;
                        dst[..copy_len].copy_from_slice(&host[..copy_len]);
                        dst[copy_len] = 0;
                    }
                    0
                }
                "_getifaddrs" => {
                    if registers[0] != 0 {
                        writable_slice(registers[0], 8, &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable getifaddrs output.")?
                            .copy_from_slice(&0_u64.to_le_bytes());
                    }
                    0
                }
                "_freeifaddrs" => 0,
                "_inet_ntop" => {
                    let af = registers[0] as i32;
                    let src_ptr = registers[1];
                    let dst_ptr = registers[2];
                    let size = registers[3] as usize;
                    let formatted = if af == simulator_darwin::AF_INET {
                        guest_bytes_at(src_ptr, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| b.get(..4))
                            .map(|b| std::net::Ipv4Addr::new(b[0], b[1], b[2], b[3]).to_string())
                    } else if af == simulator_darwin::AF_INET6 {
                        guest_bytes_at(src_ptr, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| b.get(..16))
                            .map(|b| {
                                let octets: [u8; 16] = b.try_into().unwrap();
                                std::net::Ipv6Addr::from(octets).to_string()
                            })
                    } else {
                        None
                    };
                    if let Some(text_ip) = formatted
                        && text_ip.len() < size
                    {
                        let dst = writable_slice(
                            dst_ptr,
                            text_ip.len() + 1,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )
                        .ok_or("Unwritable inet_ntop destination.")?;
                        dst[..text_ip.len()].copy_from_slice(text_ip.as_bytes());
                        dst[text_ip.len()] = 0;
                        dst_ptr
                    } else {
                        0
                    }
                }
                "_inet_pton" => {
                    let af = registers[0] as i32;
                    let src_str = std::str::from_utf8(guest_string(registers[1])?).unwrap_or("");
                    let dst_ptr = registers[2];
                    if af == simulator_darwin::AF_INET {
                        if let Ok(ip) = src_str.parse::<std::net::Ipv4Addr>() {
                            writable_slice(dst_ptr, 4, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable inet_pton destination.")?
                                .copy_from_slice(&ip.octets());
                            1
                        } else {
                            0
                        }
                    } else if af == simulator_darwin::AF_INET6 {
                        if let Ok(ip) = src_str.parse::<std::net::Ipv6Addr>() {
                            writable_slice(dst_ptr, 16, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable inet_pton destination.")?
                                .copy_from_slice(&ip.octets());
                            1
                        } else {
                            0
                        }
                    } else {
                        u64::MAX
                    }
                }
                "_socket" => {
                    let domain = registers[0] as i32;
                    match vfs.alloc_socket(domain) {
                        Ok(fd) => fd as u64,
                        Err(err) => {
                            let loc = if let Some(&loc) = thread_errno_addrs.get(&current_tid) {
                                loc
                            } else {
                                let loc = heap.alloc(16, 16, true)?;
                                thread_errno_addrs.insert(current_tid, loc);
                                loc
                            };
                            writable_slice(loc, 4, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest errno.")?
                                .copy_from_slice(&err.to_le_bytes());
                            u64::MAX
                        }
                    }
                }
                "_setsockopt" => 0,
                "_getsockopt" => {
                    let optval_ptr = registers[3];
                    let optlen_ptr = registers[4];
                    if optval_ptr != 0 && optlen_ptr != 0 {
                        let len = guest_bytes_at(
                            optlen_ptr,
                            readable_regions(&text, &threads, &heap, &data),
                        )
                        .and_then(|b| b.get(..4))
                        .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize)
                        .unwrap_or(0)
                        .min(64);
                        if len > 0 {
                            let dst = writable_slice(
                                optval_ptr,
                                len,
                                &mut threads,
                                &mut heap,
                                &mut data,
                            )
                            .ok_or("Unwritable getsockopt optval.")?;
                            dst.fill(0);
                        }
                    }
                    0
                }
                "_bind" => {
                    let fd = registers[0] as i32;
                    let addr_ptr = registers[1];
                    let addr_len = (registers[2] as usize).min(256);
                    let addr_bytes = guest_bytes_at(
                        addr_ptr,
                        readable_regions(&text, &threads, &heap, &data),
                    )
                    .and_then(|b| b.get(..addr_len))
                    .ok_or("Unmapped bind sockaddr.")?
                    .to_vec();
                    match vfs.bind_socket(fd, &addr_bytes) {
                        Ok(()) => 0,
                        Err(err) => {
                            let loc = if let Some(&loc) = thread_errno_addrs.get(&current_tid) {
                                loc
                            } else {
                                let loc = heap.alloc(16, 16, true)?;
                                thread_errno_addrs.insert(current_tid, loc);
                                loc
                            };
                            writable_slice(loc, 4, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest errno.")?
                                .copy_from_slice(&err.to_le_bytes());
                            u64::MAX
                        }
                    }
                }
                "_listen" => {
                    let fd = registers[0] as i32;
                    match vfs.listen_socket(fd) {
                        Ok(()) => 0,
                        Err(err) => {
                            let loc = if let Some(&loc) = thread_errno_addrs.get(&current_tid) {
                                loc
                            } else {
                                let loc = heap.alloc(16, 16, true)?;
                                thread_errno_addrs.insert(current_tid, loc);
                                loc
                            };
                            writable_slice(loc, 4, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest errno.")?
                                .copy_from_slice(&err.to_le_bytes());
                            u64::MAX
                        }
                    }
                }
                "_getsockname" => {
                    let fd = registers[0] as i32;
                    let addr_ptr = registers[1];
                    let len_ptr = registers[2];
                    match vfs.socket_name(fd) {
                        Ok(sa) => {
                            if len_ptr != 0 {
                                let cap = guest_bytes_at(
                                    len_ptr,
                                    readable_regions(&text, &threads, &heap, &data),
                                )
                                .and_then(|b| b.get(..4))
                                .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize)
                                .unwrap_or(0);
                                let copy_len = sa.len().min(cap);
                                if addr_ptr != 0 && copy_len > 0 {
                                    writable_slice(
                                        addr_ptr,
                                        copy_len,
                                        &mut threads,
                                        &mut heap,
                                        &mut data,
                                    )
                                    .ok_or("Unwritable getsockname sockaddr.")?
                                    .copy_from_slice(&sa[..copy_len]);
                                }
                                writable_slice(len_ptr, 4, &mut threads, &mut heap, &mut data)
                                    .ok_or("Unwritable getsockname len.")?
                                    .copy_from_slice(&(sa.len() as u32).to_le_bytes());
                            }
                            0
                        }
                        Err(err) => {
                            let loc = if let Some(&loc) = thread_errno_addrs.get(&current_tid) {
                                loc
                            } else {
                                let loc = heap.alloc(16, 16, true)?;
                                thread_errno_addrs.insert(current_tid, loc);
                                loc
                            };
                            writable_slice(loc, 4, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest errno.")?
                                .copy_from_slice(&err.to_le_bytes());
                            u64::MAX
                        }
                    }
                }
                "_shutdown" => {
                    let fd = registers[0] as i32;
                    let how = registers[1] as i32;
                    match vfs.shutdown_socket(fd, how) {
                        Ok(()) => 0,
                        Err(err) => {
                            let loc = if let Some(&loc) = thread_errno_addrs.get(&current_tid) {
                                loc
                            } else {
                                let loc = heap.alloc(16, 16, true)?;
                                thread_errno_addrs.insert(current_tid, loc);
                                loc
                            };
                            writable_slice(loc, 4, &mut threads, &mut heap, &mut data)
                                .ok_or("Unwritable guest errno.")?
                                .copy_from_slice(&err.to_le_bytes());
                            u64::MAX
                        }
                    }
                }
                "_accept" | "_recvfrom" | "_recvmsg" | "_connect" | "_sendto" | "_sendmsg" => {
                    let err: i32 = match name.as_str() {
                        "_connect" => 61,                // ECONNREFUSED
                        "_sendto" | "_sendmsg" => 57,    // ENOTCONN
                        _ => 35,                         // EAGAIN
                    };
                    let loc = if let Some(&loc) = thread_errno_addrs.get(&current_tid) {
                        loc
                    } else {
                        let loc = heap.alloc(16, 16, true)?;
                        thread_errno_addrs.insert(current_tid, loc);
                        loc
                    };
                    writable_slice(loc, 4, &mut threads, &mut heap, &mut data)
                        .ok_or("Unwritable guest errno.")?
                        .copy_from_slice(&err.to_le_bytes());
                    u64::MAX
                }
                "_getpid" => 1000,
                "_getuid" | "_geteuid" | "_getgid" | "_getegid" => 501,
                "_time" => {
                    let secs = 1_760_000_000 + (guest_time_ns / 1_000_000_000);
                    if registers[0] != 0
                        && let Some(slot) =
                            writable_slice(registers[0], 8, &mut threads, &mut heap, &mut data)
                    {
                        slot.copy_from_slice(&(secs as i64).to_le_bytes());
                    }
                    secs
                }
                "_tzset" => 0,
                "_localtime_r" | "_gmtime_r" => {
                    let t_ptr = registers[0];
                    let out_ptr = registers[1];
                    let secs =
                        guest_bytes_at(t_ptr, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|b| u64_at(b, 0).ok())
                            .unwrap_or(0) as i64;
                    // Howard Hinnant's civil-from-days algorithm (UTC).
                    let days = secs.div_euclid(86_400);
                    let rem = secs.rem_euclid(86_400);
                    let z = days + 719_468;
                    let era = z.div_euclid(146_097);
                    let doe = (z - era * 146_097) as u64;
                    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
                    let y = yoe as i64 + era * 400;
                    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
                    let mp = (5 * doy + 2) / 153;
                    let day = (doy - (153 * mp + 2) / 5 + 1) as i32;
                    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as i32;
                    let year = (y + i64::from(month <= 2)) as i32;
                    let wday = ((days + 4).rem_euclid(7)) as i32;
                    let tm_sec = (rem % 60) as i32;
                    let tm_min = ((rem / 60) % 60) as i32;
                    let tm_hour = (rem / 3600) as i32;
                    let mut buf = [0_u8; 56];
                    let fields = [
                        tm_sec,
                        tm_min,
                        tm_hour,
                        day,
                        month - 1,
                        year - 1900,
                        wday,
                        doy as i32,
                        0, // tm_isdst
                    ];
                    for (idx, field) in fields.into_iter().enumerate() {
                        buf[idx * 4..idx * 4 + 4].copy_from_slice(&field.to_le_bytes());
                    }
                    let utc_str = intern_nsstring(b"UTC", &mut object_strings, &mut data)?
                        + simulator_strings::UTF8_BIAS;
                    buf[48..56].copy_from_slice(&utc_str.to_le_bytes());
                    writable_slice(out_ptr, 56, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!("{name} writes outside writable memory at {out_ptr:#x}.")
                        })?
                        .copy_from_slice(&buf);
                    out_ptr
                }
                "_gettimeofday" => {
                    guest_time_ns = guest_time_ns.saturating_add(10);
                    if registers[0] != 0 {
                        let secs: i64 = 1_760_000_000 + (guest_time_ns / 1_000_000_000) as i64;
                        let usecs: i32 = ((guest_time_ns % 1_000_000_000) / 1_000) as i32;
                        let slot =
                            writable_slice(registers[0], 16, &mut threads, &mut heap, &mut data)
                                .ok_or("gettimeofday writes outside writable memory.")?;
                        slot[0..8].copy_from_slice(&secs.to_le_bytes());
                        slot[8..12].copy_from_slice(&usecs.to_le_bytes());
                        slot[12..16].fill(0);
                    }
                    0
                }
                "_clock_gettime" => {
                    guest_time_ns = guest_time_ns.saturating_add(10);
                    let clock_id = registers[0] as i32;
                    let base_secs: i64 = if clock_id == 0 { 1_760_000_000 } else { 0 };
                    let secs = base_secs + (guest_time_ns / 1_000_000_000) as i64;
                    let nsecs = (guest_time_ns % 1_000_000_000) as i64;
                    let slot = writable_slice(registers[1], 16, &mut threads, &mut heap, &mut data)
                        .ok_or("clock_gettime writes outside writable memory.")?;
                    slot[0..8].copy_from_slice(&secs.to_le_bytes());
                    slot[8..16].copy_from_slice(&nsecs.to_le_bytes());
                    0
                }
                "_clock_gettime_nsec_np" => {
                    guest_time_ns = guest_time_ns.saturating_add(10);
                    guest_time_ns
                }
                "_setlocale" => {
                    let s = intern_nsstring(b"en_US.UTF-8", &mut object_strings, &mut data)?;
                    s + simulator_strings::UTF8_BIAS
                }
                "_posix_madvise" | "_isatty" | "_tcgetattr" | "_utime" => 0,
                "_strerror" => {
                    let s = intern_nsstring(b"error", &mut object_strings, &mut data)?;
                    s + simulator_strings::UTF8_BIAS
                }
                "_strerror_r" => {
                    let buf_ptr = registers[1];
                    let len = usize::try_from(registers[2]).unwrap_or(0);
                    let msg = b"error\0";
                    if buf_ptr != 0 && len >= msg.len() {
                        writable_slice(buf_ptr, msg.len(), &mut threads, &mut heap, &mut data)
                            .ok_or("Unwritable strerror_r buffer.")?
                            .copy_from_slice(msg);
                    }
                    0
                }
                "_strspn" | "_strcspn" => {
                    let s = guest_string(registers[0])?;
                    let set = guest_string(registers[1])?;
                    let count = if name == "_strspn" {
                        s.iter().take_while(|b| set.contains(b)).count()
                    } else {
                        s.iter().take_while(|b| !set.contains(b)).count()
                    };
                    count as u64
                }
                "_strcat" | "_strncat" => {
                    let dst_ptr = registers[0];
                    let src = guest_string(registers[1])?.to_vec();
                    let max_n = if name == "_strncat" {
                        usize::try_from(registers[2]).unwrap_or(src.len())
                    } else {
                        src.len()
                    };
                    let add_len = src.len().min(max_n);
                    let existing_len = guest_string(dst_ptr)?.len();
                    let target = writable_slice(
                        dst_ptr + existing_len as u64,
                        add_len + 1,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or("Unwritable strcat destination.")?;
                    target[..add_len].copy_from_slice(&src[..add_len]);
                    target[add_len] = 0;
                    dst_ptr
                }
                "_strtod" | "_strtod_l" | "_strtof_l" => {
                    let s_ptr = registers[0];
                    let end_ptr = registers[1];
                    let raw = guest_string(s_ptr)?;
                    let s = String::from_utf8_lossy(raw);
                    let trimmed_start = s.len() - s.trim_start().len();
                    let rest = &s[trimmed_start..];
                    let mut consumed = 0usize;
                    let bytes = rest.as_bytes();
                    if consumed < bytes.len() && matches!(bytes[consumed], b'+' | b'-') {
                        consumed += 1;
                    }
                    let mut saw_digit = false;
                    while consumed < bytes.len() && bytes[consumed].is_ascii_digit() {
                        saw_digit = true;
                        consumed += 1;
                    }
                    if consumed < bytes.len() && bytes[consumed] == b'.' {
                        consumed += 1;
                        while consumed < bytes.len() && bytes[consumed].is_ascii_digit() {
                            saw_digit = true;
                            consumed += 1;
                        }
                    }
                    if saw_digit
                        && consumed < bytes.len()
                        && matches!(bytes[consumed], b'e' | b'E')
                    {
                        let save = consumed;
                        consumed += 1;
                        if consumed < bytes.len() && matches!(bytes[consumed], b'+' | b'-') {
                            consumed += 1;
                        }
                        let mut exp_digits = false;
                        while consumed < bytes.len() && bytes[consumed].is_ascii_digit() {
                            exp_digits = true;
                            consumed += 1;
                        }
                        if !exp_digits {
                            consumed = save;
                        }
                    }
                    let (val, end_off) = if saw_digit {
                        (
                            rest[..consumed].parse::<f64>().unwrap_or(0.0),
                            trimmed_start + consumed,
                        )
                    } else {
                        (0.0, 0)
                    };
                    if end_ptr != 0
                        && let Some(slot) =
                            writable_slice(end_ptr, 8, &mut threads, &mut heap, &mut data)
                    {
                        slot.copy_from_slice(&(s_ptr + end_off as u64).to_le_bytes());
                    }
                    vectors[0] = [0; 16];
                    if name == "_strtof_l" {
                        vectors[0][..4].copy_from_slice(&(val as f32).to_le_bytes());
                    } else {
                        vectors[0][..8].copy_from_slice(&val.to_le_bytes());
                    }
                    0
                }
                "_remainder" => {
                    let x = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
                    let y = f64::from_le_bytes(vectors[1][..8].try_into().unwrap());
                    let r = if y == 0.0 || !x.is_finite() || y.is_nan() {
                        f64::NAN
                    } else {
                        x - (x / y).round_ties_even() * y
                    };
                    vectors[0] = [0; 16];
                    vectors[0][..8].copy_from_slice(&r.to_le_bytes());
                    0
                }
                "_nextafterf" => {
                    let x = f32::from_le_bytes(vectors[0][..4].try_into().unwrap());
                    let y = f32::from_le_bytes(vectors[1][..4].try_into().unwrap());
                    let r = if x.is_nan() || y.is_nan() {
                        f32::NAN
                    } else if x == y {
                        y
                    } else if x < y {
                        x.next_up()
                    } else {
                        x.next_down()
                    };
                    vectors[0] = [0; 16];
                    vectors[0][..4].copy_from_slice(&r.to_le_bytes());
                    0
                }
                "_if_nametoindex" => {
                    let iface = guest_string(registers[0]).unwrap_or(&[]);
                    u64::from(iface == b"lo0")
                }
                "_DNSServiceRefDeallocate" | "_DNSServiceSetDispatchQueue" => 0,
                "_DNSServiceRegister" => (-65537_i32 as u32) as u64,
                "_arc4random" => {
                    rng_state = rng_state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1);
                    (rng_state >> 32) & u64::from(u32::MAX)
                }
                "_arc4random_buf" => {
                    let count = usize::try_from(registers[1]).unwrap_or(0).min(1_048_576);
                    if count > 0 {
                        let slot =
                            writable_slice(registers[0], count, &mut threads, &mut heap, &mut data)
                                .ok_or("arc4random_buf writes outside writable memory.")?;
                        for byte in slot.iter_mut() {
                            rng_state = rng_state
                                .wrapping_mul(6_364_136_223_846_793_005)
                                .wrapping_add(1);
                            *byte = (rng_state >> 56) as u8;
                        }
                    }
                    0
                }
                "_sysctlbyname" => {
                    let key = guest_string(registers[0])?.to_vec();
                    let oldp = registers[1];
                    let oldlenp = registers[2];
                    let value_u64 = match key.as_slice() {
                        b"hw.ncpu" | b"hw.activecpu" | b"hw.logicalcpu" | b"hw.physicalcpu" => {
                            Some(4_u64)
                        }
                        b"hw.memsize" => Some(4 * 1024 * 1024 * 1024_u64),
                        b"hw.pagesize" | b"vm.pagesize" => Some(4096_u64),
                        _ => None,
                    };
                    if let Some(val) = value_u64 {
                        let avail = if oldlenp != 0 {
                            guest_bytes_at(oldlenp, readable_regions(&text, &threads, &heap, &data))
                                .and_then(|b| u64_at(b, 0).ok())
                                .unwrap_or(8) as usize
                        } else {
                            8
                        };
                        let width = avail.min(8);
                        if oldp != 0
                            && width > 0
                            && let Some(slot) =
                                writable_slice(oldp, width, &mut threads, &mut heap, &mut data)
                        {
                            slot.copy_from_slice(&val.to_le_bytes()[..width]);
                        }
                        if oldlenp != 0
                            && let Some(slot) =
                                writable_slice(oldlenp, 8, &mut threads, &mut heap, &mut data)
                        {
                            slot.copy_from_slice(&(width as u64).to_le_bytes());
                        }
                        0
                    } else {
                        u64::MAX
                    }
                }
                "_fstat" => {
                    let fd = registers[0] as i32;
                    let stat_ptr = registers[1];
                    if let Some(file) = vfs.files.get(&fd) {
                        let mut buf = [0_u8; 144];
                        GuestVfs::fill_darwin_stat(file, &mut buf);
                        writable_slice(stat_ptr, 144, &mut threads, &mut heap, &mut data)
                            .ok_or_else(|| {
                                format!("fstat writes outside writable memory at {stat_ptr:#x}.")
                            })?
                            .copy_from_slice(&buf);
                        0
                    } else {
                        u64::MAX
                    }
                }
                "_stat" | "_lstat" => {
                    let path_bytes = guest_string(registers[0])?;
                    let path_str = String::from_utf8_lossy(path_bytes);
                    let stat_ptr = registers[1];
                    match vfs.open_at(-2, &path_str, app_bundle_dir.as_deref()) {
                        Ok(fd) => {
                            let file = vfs.files.remove(&fd).unwrap();
                            let mut buf = [0_u8; 144];
                            GuestVfs::fill_darwin_stat(&file, &mut buf);
                            writable_slice(stat_ptr, 144, &mut threads, &mut heap, &mut data)
                                .ok_or_else(|| {
                                    format!("stat writes outside writable memory at {stat_ptr:#x}.")
                                })?
                                .copy_from_slice(&buf);
                            0
                        }
                        Err(_) => u64::MAX,
                    }
                }
                "_read" | "_pread" => {
                    let fd = registers[0] as i32;
                    let buf_ptr = registers[1];
                    let count = usize::try_from(registers[2])
                        .unwrap_or(0)
                        .min(16 * 1024 * 1024);
                    let explicit_offset = (name == "_pread").then_some(registers[3] as usize);
                    if let Some(file) = vfs.files.get_mut(&fd) {
                        let start = explicit_offset.unwrap_or(file.pos);
                        let avail = file.bytes.len().saturating_sub(start).min(count);
                        if avail > 0 {
                            let slice = file.bytes[start..start + avail].to_vec();
                            writable_slice(buf_ptr, avail, &mut threads, &mut heap, &mut data)
                                .ok_or_else(|| {
                                    format!(
                                        "{name} writes outside writable memory at {buf_ptr:#x}."
                                    )
                                })?
                                .copy_from_slice(&slice);
                            if explicit_offset.is_none() {
                                file.pos += avail;
                            }
                        }
                        avail as u64
                    } else if explicit_offset.is_none()
                        && let Some(GuestFdKind::PipeRead(pipe_id)) = vfs.extra_fds.get(&fd)
                    {
                        let pipe_id = *pipe_id;
                        let avail = vfs.pipes[pipe_id].len().min(count);
                        if avail > 0 {
                            let bytes: Vec<u8> = vfs.pipes[pipe_id].drain(..avail).collect();
                            writable_slice(buf_ptr, avail, &mut threads, &mut heap, &mut data)
                                .ok_or_else(|| {
                                    format!("read writes outside writable memory at {buf_ptr:#x}.")
                                })?
                                .copy_from_slice(&bytes);
                        }
                        avail as u64
                    } else {
                        u64::MAX
                    }
                }
                "_lseek" => {
                    let fd = registers[0] as i32;
                    let offset = registers[1] as i64;
                    let whence = registers[2] as i32;
                    if let Some(file) = vfs.files.get_mut(&fd) {
                        let base = match whence {
                            0 => 0_i64,
                            1 => file.pos as i64,
                            2 => file.bytes.len() as i64,
                            _ => return Ok(u64::MAX),
                        };
                        let next = (base + offset).max(0) as usize;
                        file.pos = next;
                        next as u64
                    } else {
                        u64::MAX
                    }
                }
                "_fcntl" => 0,
                "_mmap" => {
                    let hint = registers[0];
                    let len = usize::try_from(registers[1])
                        .ok()
                        .filter(|&l| l > 0)
                        .ok_or("Guest mmap invalid length.")?;
                    let prot = registers[2] as u32;
                    let flags = registers[3] as u32;
                    let fd = registers[4] as i32;
                    let file_offset = registers[5] as usize;
                    let aligned_len = len.next_multiple_of(4096);
                    let is_fixed = (flags & 0x10) != 0 && hint != 0;
                    let addr = if is_fixed {
                        // Trim/remove any existing overlapping mapping at [hint, hint + aligned_len).
                        let end = hint + aligned_len as u64;
                        let mut updated = Vec::with_capacity(data.len());
                        for seg in data.drain(..) {
                            let seg_end = seg.address + seg.bytes.len() as u64;
                            if seg_end <= hint || seg.address >= end {
                                updated.push(seg);
                            } else {
                                total_mmap_bytes = total_mmap_bytes.saturating_sub(seg.bytes.len());
                                if seg.address < hint {
                                    let keep = (hint - seg.address) as usize;
                                    total_mmap_bytes += keep;
                                    updated.push(MappedData {
                                        address: seg.address,
                                        writable: seg.writable,
                                        executable: seg.executable,
                                        bytes: seg.bytes[..keep].to_vec(),
                                    });
                                }
                                if seg_end > end {
                                    let skip = (end - seg.address) as usize;
                                    let keep = seg.bytes.len() - skip;
                                    total_mmap_bytes += keep;
                                    updated.push(MappedData {
                                        address: end,
                                        writable: seg.writable,
                                        executable: seg.executable,
                                        bytes: seg.bytes[skip..].to_vec(),
                                    });
                                }
                            }
                        }
                        data = updated;
                        hint
                    } else {
                        let a = next_mmap_addr;
                        next_mmap_addr += aligned_len as u64 + 4096;
                        a
                    };
                    if total_mmap_bytes
                        .checked_add(aligned_len)
                        .is_none_or(|t| t > GUEST_MMAP_LIMIT)
                    {
                        return Err("Guest mmap budget exceeded.".into());
                    }
                    let mut bytes = vec![0_u8; aligned_len];
                    let is_anon = (flags & 0x1000) != 0 || fd < 0;
                    if !is_anon {
                        let Some(file) = vfs.files.get(&fd) else {
                            return Err(format!("Guest mmap of unknown fd {fd}."));
                        };
                        if file_offset < file.bytes.len() {
                            let avail = (file.bytes.len() - file_offset).min(len);
                            bytes[..avail]
                                .copy_from_slice(&file.bytes[file_offset..file_offset + avail]);
                        }
                    }
                    total_mmap_bytes += aligned_len;
                    data.push(MappedData {
                        address: addr,
                        writable: (prot & 2) != 0,
                        executable: (prot & 4) != 0,
                        bytes,
                    });
                    coalesce_mapped_data(&mut data);
                    addr
                }
                "_munmap" | "_vm_deallocate" => {
                    let (addr, raw_len) = if name == "_vm_deallocate" {
                        (registers[1], registers[2])
                    } else {
                        (registers[0], registers[1])
                    };
                    let len = usize::try_from(raw_len).unwrap_or(0).next_multiple_of(4096);
                    if len > 0 {
                        let end = addr.saturating_add(len as u64);
                        let mut updated = Vec::with_capacity(data.len());
                        for seg in data.drain(..) {
                            let seg_end = seg.address + seg.bytes.len() as u64;
                            if seg.address < GUEST_MMAP_BASE
                                || seg_end <= addr
                                || seg.address >= end
                            {
                                updated.push(seg);
                            } else {
                                total_mmap_bytes = total_mmap_bytes.saturating_sub(seg.bytes.len());
                                if seg.address < addr {
                                    let keep = (addr - seg.address) as usize;
                                    total_mmap_bytes += keep;
                                    updated.push(MappedData {
                                        address: seg.address,
                                        writable: seg.writable,
                                        executable: seg.executable,
                                        bytes: seg.bytes[..keep].to_vec(),
                                    });
                                }
                                if seg_end > end {
                                    let skip = (end - seg.address) as usize;
                                    let keep = seg.bytes.len() - skip;
                                    total_mmap_bytes += keep;
                                    updated.push(MappedData {
                                        address: end,
                                        writable: seg.writable,
                                        executable: seg.executable,
                                        bytes: seg.bytes[skip..].to_vec(),
                                    });
                                }
                            }
                        }
                        data = updated;
                    }
                    0
                }
                "_mprotect" => {
                    let addr = registers[0];
                    let len = usize::try_from(registers[1])
                        .unwrap_or(0)
                        .next_multiple_of(4096);
                    let prot = registers[2] as u32;
                    let new_w = (prot & 2) != 0;
                    let new_x = (prot & 4) != 0;
                    if len > 0 {
                        let end = addr.saturating_add(len as u64);
                        let mut updated = Vec::with_capacity(data.len());
                        for seg in data.drain(..) {
                            let seg_end = seg.address + seg.bytes.len() as u64;
                            if seg_end <= addr || seg.address >= end {
                                updated.push(seg);
                            } else {
                                let mid_start = seg.address.max(addr);
                                let mid_end = seg_end.min(end);
                                if seg.address < mid_start {
                                    let keep = (mid_start - seg.address) as usize;
                                    updated.push(MappedData {
                                        address: seg.address,
                                        writable: seg.writable,
                                        executable: seg.executable,
                                        bytes: seg.bytes[..keep].to_vec(),
                                    });
                                }
                                let off = (mid_start - seg.address) as usize;
                                let mid_len = (mid_end - mid_start) as usize;
                                updated.push(MappedData {
                                    address: mid_start,
                                    writable: new_w,
                                    executable: new_x,
                                    bytes: seg.bytes[off..off + mid_len].to_vec(),
                                });
                                if mid_end < seg_end {
                                    let skip = (mid_end - seg.address) as usize;
                                    updated.push(MappedData {
                                        address: mid_end,
                                        writable: seg.writable,
                                        executable: seg.executable,
                                        bytes: seg.bytes[skip..].to_vec(),
                                    });
                                }
                            }
                        }
                        data = updated;
                        coalesce_mapped_data(&mut data);
                    }
                    0
                }
                "_madvise" | "_sigaction" | "_sys_icache_invalidate" => 0,
                "_dladdr" => 0,
                "_uname" => {
                    let mut buf = [0_u8; 1280];
                    let fields: [(usize, &[u8]); 5] = [
                        (0, b"Darwin"),
                        (256, b"ycode-sim"),
                        (512, b"24.0.0"),
                        (768, b"Darwin Kernel Version 24.0.0"),
                        (1024, b"arm64"),
                    ];
                    for (off, val) in fields {
                        buf[off..off + val.len()].copy_from_slice(val);
                    }
                    writable_slice(registers[0], 1280, &mut threads, &mut heap, &mut data)
                        .ok_or_else(|| {
                            format!(
                                "uname writes outside writable memory at {:#x}.",
                                registers[0]
                            )
                        })?
                        .copy_from_slice(&buf);
                    0
                }
                "_getpagesize" => 4096,
                "_sysconf" => match registers[0] as i32 {
                    29 => 4096, // _SC_PAGESIZE on Darwin
                    58 => 4,    // _SC_NPROCESSORS_ONLN on Darwin
                    57 => 4,    // _SC_NPROCESSORS_CONF on Darwin
                    _ => 4096,
                },
                "_getenv" => {
                    // Guest environment is explicit and never reads host variables.
                    if guest_string(registers[0])? == b"HOME" {
                        GUEST_HOME
                    } else {
                        0
                    }
                }
                name if simulator_darwin::call_math_import(name, &mut vectors) => 0,
                _ => host_call(name, registers[0])?,
            };
            pc = registers[30];
            if pc == HOST_RETURN {
                return Ok(registers[0]);
            }
            continue;
        }
        let current_pc = pc;
        let instruction = if last_fetch.0 {
            text.get(last_fetch.1)
                .and_then(|(base, bytes)| {
                    let offset = guest_offset(pc, *base, bytes.len(), 4)?;
                    offset
                        .is_multiple_of(4)
                        .then(|| u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()))
                })
        } else {
            data.get(last_fetch.1)
                .filter(|segment| segment.executable)
                .and_then(|segment| {
                    let offset = guest_offset(pc, segment.address, segment.bytes.len(), 4)?;
                    offset.is_multiple_of(4).then(|| {
                        u32::from_le_bytes(segment.bytes[offset..offset + 4].try_into().unwrap())
                    })
                })
        };
        let instruction = match instruction {
            Some(word) => word,
            None => text
                .iter()
                .enumerate()
                .find_map(|(idx, (base, bytes))| {
                    let offset = guest_offset(pc, *base, bytes.len(), 4)?;
                    if offset.is_multiple_of(4) {
                        last_fetch = (true, idx);
                        Some(u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap()))
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    data.iter().enumerate().find_map(|(idx, segment)| {
                        if !segment.executable {
                            return None;
                        }
                        let offset = guest_offset(pc, segment.address, segment.bytes.len(), 4)?;
                        if offset.is_multiple_of(4) {
                            last_fetch = (false, idx);
                            Some(u32::from_le_bytes(
                                segment.bytes[offset..offset + 4].try_into().unwrap(),
                            ))
                        } else {
                            None
                        }
                    })
                })
                .ok_or_else(|| {
                    format!(
                        "Invalid instruction fetch at guest address {pc:#x} (lr={:#x}, fp={:#x}, thread={}).",
                        registers[30], registers[29], threads[current_tid].name
                    )
                })?,
        };
        pc += 4;
        let destination = (instruction & 31) as usize;
        let source = ((instruction >> 5) & 31) as usize;
        match opcode_cache.decode(current_pc, instruction) {
            // 32/64-bit scaled unsigned LDR/STR and signed unscaled or indexed loads and stores.
            Opcode::LoadStore => {
                if source == 31 && !sp.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {sp:#x}."));
                }
                let base = if source == 31 { sp } else { registers[source] };
                let width = if instruction & (1 << 30) != 0 { 8 } else { 4 };
                let acquire = instruction & 0xbfff_fc00 == 0xb8bf_c000;
                let ordered = matches!(instruction & 0xbfff_fc00, 0x889f_fc00 | 0x88df_fc00);
                let register_offset =
                    !acquire && !ordered && instruction & 0xbfa0_0c00 == 0xb820_0800;
                let displacement = if acquire || ordered {
                    0
                } else if register_offset {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let option = (instruction >> 13) & 7;
                    let index = extend_register(if rm == 31 { 0 } else { registers[rm] }, option);
                    if instruction & (1 << 12) == 0 {
                        index as i64
                    } else {
                        index.wrapping_mul(width as u64) as i64
                    }
                } else if instruction & (1 << 24) != 0 {
                    i64::from((instruction >> 10) & 0xfff) * width as i64
                } else {
                    let immediate = ((instruction >> 12) & 0x1ff) as i16;
                    i64::from(immediate << 7 >> 7)
                };
                let scaled = instruction & (1 << 24) != 0;
                let mode = if scaled || register_offset || acquire || ordered {
                    0
                } else {
                    (instruction >> 10) & 3
                };
                let writeback = mode & 1 != 0;
                if writeback && source != 31 && source == destination {
                    return Err(format!(
                        "Unpredictable ARM64 register overlap at {current_pc:#x}."
                    ));
                }
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                let load = acquire || instruction & (1 << 22) != 0;
                if load {
                    let value = if pointer_import_bloom.may_contain(address)
                        && let Some(name) = pointer_imports.get(&address)
                    {
                        if width != 8 {
                            return Err(format!(
                                "Partial read of iOS pointer import at {address:#x}."
                            ));
                        }
                        match name.as_str() {
                            name if is_callable_pointer(name) => address,
                            "___stack_chk_guard" => STACK_GUARD_ADDRESS,
                            "__DefaultRuneLocale" => GUEST_DEFAULT_RUNE_LOCALE,
                            name if SyntheticClass::from_symbol(name).is_some() => {
                                SyntheticClass::from_symbol(name)
                                    .unwrap()
                                    .address(GUEST_SYNTHETIC_CLASS_BASE)
                            }
                            name if synthetic_globals.contains_key(name) => synthetic_globals[name],
                            name if swift.data_symbol(name).is_some() => {
                                swift.data_symbol(name).unwrap()
                            }
                            _ => bound_export(address, name, &binding_libraries, &libraries)?
                                .ok_or_else(|| {
                                    format!("Unresolved iOS pointer import {name} at {address:#x}.")
                                })?,
                        }
                    } else if address == STACK_GUARD_ADDRESS {
                        STACK_GUARD_VALUE
                    } else {
                        let bytes = fast_read_bytes(
                            address,
                            width,
                            current_tid,
                            &mut last_data_read,
                            &text,
                            &threads,
                            &heap,
                            &data,
                        )
                        .ok_or_else(|| {
                            format!("Guest read outside mapped memory at {address:#x}.")
                        })?;
                        load_word(bytes, 0, width)?
                    };
                    if destination != 31 {
                        registers[destination] = value;
                    }
                } else {
                    if pointer_import_bloom.may_overlap(
                        address.saturating_sub(7),
                        address.saturating_add(width as u64 - 1),
                    ) && pointer_imports
                        .range(address.saturating_sub(7)..=address.saturating_add(width as u64 - 1))
                        .next()
                        .is_some()
                    {
                        return Err(format!(
                            "Guest write to an iOS pointer import at {address:#x}."
                        ));
                    }
                    let bytes = fast_writable_slice(
                        address,
                        width,
                        current_tid,
                        &mut last_data_write,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or_else(|| {
                        format!("Guest write outside writable memory at {address:#x}.")
                    })?;
                    bytes.copy_from_slice(&registers[destination].to_le_bytes()[..width]);
                }
                if writeback {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // ADD/SUB immediate. Rn=31 means SP, while flag-setting Rd=31 discards the result.
            Opcode::AddSubImmediate => {
                let shift = ((instruction >> 22) & 1) * 12;
                let immediate = u64::from((instruction >> 10) & 0xfff) << shift;
                let base = if source == 31 { sp } else { registers[source] };
                let set_flags = instruction & (1 << 29) != 0;
                let state = if set_flags {
                    &mut flags
                } else {
                    &mut Flags::default()
                };
                let value = state.arithmetic(
                    base,
                    immediate,
                    instruction & (1 << 30) != 0,
                    instruction >> 31 == 1,
                );
                if destination != 31 {
                    registers[destination] = value;
                } else if !set_flags {
                    sp = value;
                }
            }
            // B.cond branches according to the NZCV flags.
            Opcode::BranchConditional => {
                if flags.matches(instruction & 15) {
                    let displacement = ((((instruction >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4;
                    pc = current_pc.wrapping_add_signed(i64::from(displacement));
                }
            }
            // CBZ and CBNZ test either the full register or its low 32 bits.
            Opcode::CompareBranch => {
                let value = registers[destination];
                let zero = if instruction >> 31 == 1 {
                    value == 0
                } else {
                    value as u32 == 0
                };
                if zero == (instruction & (1 << 24) == 0) {
                    let displacement = ((((instruction >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4;
                    pc = current_pc.wrapping_add_signed(i64::from(displacement));
                }
            }
            // B and BL share the same signed PC-relative displacement.
            Opcode::BranchImmediate => {
                let displacement = i64::from((instruction as i32) << 6 >> 4);
                if instruction >> 31 == 1 {
                    registers[30] = pc;
                }
                pc = current_pc.wrapping_add_signed(displacement);
            }
            // Architectural hints (NOP, YIELD, WFE, WFI, SEV, BTI) and memory barriers (DMB/DSB/ISB/CLREX).
            Opcode::HintOrBarrier => {}
            Opcode::Return => {
                pc = registers[source];
                if pc == HOST_RETURN {
                    return Ok(registers[0]);
                }
            }
            // Logical immediate: AND, ORR, EOR, ANDS.
            Opcode::LogicalImmediate => {
                let wide = instruction >> 31 == 1;
                let opc = (instruction >> 29) & 3;
                let imm = decode_bitmask(
                    (instruction >> 22) & 1,
                    (instruction >> 10) & 0x3f,
                    (instruction >> 16) & 0x3f,
                    wide,
                )
                .ok_or_else(|| format!("Invalid ARM64 logical immediate at {current_pc:#x}."))?;
                let lhs = if source == 31 { 0 } else { registers[source] };
                let raw = match opc {
                    0 | 3 => lhs & imm,
                    1 => lhs | imm,
                    _ => lhs ^ imm,
                };
                let value = if wide { raw } else { u64::from(raw as u32) };
                if opc == 3 {
                    let sign = if wide { 1_u64 << 63 } else { 1_u64 << 31 };
                    flags.negative = value & sign != 0;
                    flags.zero = value == 0;
                    flags.carry = false;
                    flags.overflow = false;
                    if destination != 31 {
                        registers[destination] = value;
                    }
                } else if destination != 31 {
                    registers[destination] = value;
                } else {
                    sp = value;
                }
            }
            // Logical shifted register: AND/BIC, ORR/ORN (includes MOV), EOR/EON, ANDS/BICS.
            Opcode::LogicalShiftedRegister => {
                let wide = instruction >> 31 == 1;
                let opc = (instruction >> 29) & 3;
                let shift_type = (instruction >> 22) & 3;
                let invert = instruction & (1 << 21) != 0;
                let other = ((instruction >> 16) & 31) as usize;
                let amount = (instruction >> 10) & 63;
                if !wide && amount >= 32 {
                    return Err(format!(
                        "Invalid 32-bit ARM64 logical shift at {current_pc:#x}."
                    ));
                }
                let rhs = if other == 31 { 0 } else { registers[other] };
                let shifted = match (shift_type, wide) {
                    (0, _) => rhs << amount,
                    (1, true) => rhs >> amount,
                    (1, false) => u64::from((rhs as u32) >> amount),
                    (2, true) => ((rhs as i64) >> amount) as u64,
                    (2, false) => u64::from(((rhs as i32) >> amount) as u32),
                    (3, true) => rhs.rotate_right(amount),
                    _ => u64::from((rhs as u32).rotate_right(amount)),
                };
                let rhs = if invert { !shifted } else { shifted };
                let lhs = if source == 31 { 0 } else { registers[source] };
                let raw = match opc {
                    0 | 3 => lhs & rhs,
                    1 => lhs | rhs,
                    _ => lhs ^ rhs,
                };
                let value = if wide { raw } else { u64::from(raw as u32) };
                if opc == 3 {
                    let sign = if wide { 1_u64 << 63 } else { 1_u64 << 31 };
                    flags.negative = value & sign != 0;
                    flags.zero = value == 0;
                    flags.carry = false;
                    flags.overflow = false;
                }
                if destination != 31 {
                    registers[destination] = value;
                }
            }
            // Data-processing (1 source): RBIT, REV16, REV32, REV, CLZ, CLS.
            Opcode::DataProcessing1Source => {
                let wide = instruction >> 31 == 1;
                let src = if source == 31 { 0 } else { registers[source] };
                let value = match ((instruction >> 10) & 0x3f, wide) {
                    (0, true) => src.reverse_bits(),
                    (0, false) => u64::from((src as u32).reverse_bits()),
                    (1, true) => {
                        let mut b = src.to_le_bytes();
                        for chunk in b.as_chunks_mut::<2>().0 {
                            chunk.reverse();
                        }
                        u64::from_le_bytes(b)
                    }
                    (1, false) => {
                        let mut b = (src as u32).to_le_bytes();
                        for chunk in b.as_chunks_mut::<2>().0 {
                            chunk.reverse();
                        }
                        u64::from(u32::from_le_bytes(b))
                    }
                    (2, true) => {
                        let lo = (src as u32).swap_bytes();
                        let hi = ((src >> 32) as u32).swap_bytes();
                        u64::from(lo) | (u64::from(hi) << 32)
                    }
                    (2, false) => u64::from((src as u32).swap_bytes()),
                    (3, true) => src.swap_bytes(),
                    (4, true) => u64::from(src.leading_zeros()),
                    (4, false) => u64::from((src as u32).leading_zeros()),
                    (5, true) => {
                        let x = src as i64;
                        let flipped = if x < 0 { !src } else { src };
                        u64::from(flipped.leading_zeros().saturating_sub(1))
                    }
                    (5, false) => {
                        let x = src as i32;
                        let u = src as u32;
                        let flipped = if x < 0 { !u } else { u };
                        u64::from(flipped.leading_zeros().saturating_sub(1))
                    }
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                };
                if destination != 31 {
                    registers[destination] = value;
                }
            }
            // Data-processing (2 source): UDIV, SDIV, LSLV, LSRV, ASRV, RORV.
            Opcode::DataProcessing2Source => {
                let wide = instruction >> 31 == 1;
                let other = ((instruction >> 16) & 31) as usize;
                let lhs = if source == 31 { 0 } else { registers[source] };
                let rhs = if other == 31 { 0 } else { registers[other] };
                let value = match ((instruction >> 10) & 0x3f, wide) {
                    (2, true) => lhs.checked_div(rhs).unwrap_or(0),
                    (2, false) => u64::from((lhs as u32).checked_div(rhs as u32).unwrap_or(0)),
                    (3, true) => {
                        let (a, b) = (lhs as i64, rhs as i64);
                        if b == 0 { 0 } else { a.wrapping_div(b) as u64 }
                    }
                    (3, false) => {
                        let (a, b) = (lhs as i32, rhs as i32);
                        if b == 0 {
                            0
                        } else {
                            u64::from(a.wrapping_div(b) as u32)
                        }
                    }
                    (8, true) => lhs << (rhs & 63),
                    (8, false) => u64::from((lhs as u32) << (rhs & 31)),
                    (9, true) => lhs >> (rhs & 63),
                    (9, false) => u64::from((lhs as u32) >> (rhs & 31)),
                    (10, true) => ((lhs as i64) >> (rhs & 63)) as u64,
                    (10, false) => u64::from(((lhs as i32) >> (rhs & 31)) as u32),
                    (11, true) => lhs.rotate_right((rhs & 63) as u32),
                    (11, false) => u64::from((lhs as u32).rotate_right((rhs & 31) as u32)),
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                };
                if destination != 31 {
                    registers[destination] = value;
                }
            }
            // Data-processing (3 source): MADD/MSUB/MUL, SMADDL/SMSUBL, UMADDL/UMSUBL, SMULH, UMULH.
            Opcode::DataProcessing3Source => {
                let wide = instruction >> 31 == 1;
                let op31 = (instruction >> 21) & 7;
                let o0 = (instruction >> 15) & 1;
                let rm = ((instruction >> 16) & 31) as usize;
                let ra = ((instruction >> 10) & 31) as usize;
                let a = if source == 31 { 0 } else { registers[source] };
                let b = if rm == 31 { 0 } else { registers[rm] };
                let c = if ra == 31 { 0 } else { registers[ra] };
                let value = match (wide, op31, o0) {
                    (true, 0, 0) => c.wrapping_add(a.wrapping_mul(b)),
                    (true, 0, 1) => c.wrapping_sub(a.wrapping_mul(b)),
                    (false, 0, 0) => {
                        u64::from((c as u32).wrapping_add((a as u32).wrapping_mul(b as u32)))
                    }
                    (false, 0, 1) => {
                        u64::from((c as u32).wrapping_sub((a as u32).wrapping_mul(b as u32)))
                    }
                    (true, 1, 0) => c.wrapping_add(
                        (i64::from(a as i32).wrapping_mul(i64::from(b as i32))) as u64,
                    ),
                    (true, 1, 1) => c.wrapping_sub(
                        (i64::from(a as i32).wrapping_mul(i64::from(b as i32))) as u64,
                    ),
                    (true, 5, 0) => {
                        c.wrapping_add(u64::from(a as u32).wrapping_mul(u64::from(b as u32)))
                    }
                    (true, 5, 1) => {
                        c.wrapping_sub(u64::from(a as u32).wrapping_mul(u64::from(b as u32)))
                    }
                    (true, 2, 0) => ((i128::from(a as i64) * i128::from(b as i64)) >> 64) as u64,
                    (true, 6, 0) => ((u128::from(a) * u128::from(b)) >> 64) as u64,
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                };
                if destination != 31 {
                    registers[destination] = value;
                }
            }
            // Conditional compare (CCMP/CCMN, immediate and register).
            Opcode::ConditionalCompare => {
                let cond = (instruction >> 12) & 15;
                if flags.matches(cond) {
                    let wide = instruction >> 31 == 1;
                    let sub = instruction & (1 << 30) != 0;
                    let lhs = if source == 31 { 0 } else { registers[source] };
                    let rhs = if instruction & (1 << 11) != 0 {
                        u64::from((instruction >> 16) & 31)
                    } else {
                        let rm = ((instruction >> 16) & 31) as usize;
                        if rm == 31 { 0 } else { registers[rm] }
                    };
                    flags.arithmetic(lhs, rhs, sub, wide);
                } else {
                    let nzcv = instruction & 15;
                    flags.negative = nzcv & 8 != 0;
                    flags.zero = nzcv & 4 != 0;
                    flags.carry = nzcv & 2 != 0;
                    flags.overflow = nzcv & 1 != 0;
                }
            }
            // LDR (literal) for general-purpose and SIMD/FP registers.
            Opcode::LoadLiteral => {
                let opc = (instruction >> 30) & 3;
                let vector = instruction & (1 << 26) != 0;
                let imm19 = ((((instruction >> 5) & 0x7ffff) as i32) << 13 >> 13) * 4;
                let address = current_pc.wrapping_add_signed(i64::from(imm19));
                if vector {
                    let width = match opc {
                        0 => 4,
                        1 => 8,
                        2 => 16,
                        _ => {
                            return Err(format!(
                                "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                            ));
                        }
                    };
                    let bytes =
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| bytes.get(..width))
                            .ok_or_else(|| {
                                format!("Guest literal read outside mapped memory at {address:#x}.")
                            })?;
                    vectors[destination] = [0; 16];
                    vectors[destination][..width].copy_from_slice(bytes);
                } else {
                    let width = match opc {
                        0 | 2 => 4,
                        1 => 8,
                        _ => {
                            return Err(format!(
                                "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                            ));
                        }
                    };
                    let bytes =
                        guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                            .and_then(|bytes| bytes.get(..width))
                            .ok_or_else(|| {
                                format!("Guest literal read outside mapped memory at {address:#x}.")
                            })?;
                    let value = if opc == 2 {
                        (u32_at(bytes, 0)? as i32 as i64) as u64
                    } else {
                        load_word(bytes, 0, width)?
                    };
                    if destination != 31 {
                        registers[destination] = value;
                    }
                }
            }
            // Load/store exclusive (LDXR/LDAXR/STXR/STLXR) in single-threaded guest.
            Opcode::LoadExclusive => {
                let width = 1_usize << ((instruction >> 30) & 3);
                let address = if source == 31 { sp } else { registers[source] };
                let bytes =
                    guest_bytes_at(address, readable_regions(&text, &threads, &heap, &data))
                        .and_then(|bytes| bytes.get(..width))
                        .ok_or_else(|| {
                            format!("Guest exclusive read outside mapped memory at {address:#x}.")
                        })?;
                if destination != 31 {
                    registers[destination] = load_word(bytes, 0, width)?;
                }
            }
            Opcode::StoreExclusive => {
                let width = 1_usize << ((instruction >> 30) & 3);
                let address = if source == 31 { sp } else { registers[source] };
                let status = ((instruction >> 16) & 31) as usize;
                let value = if destination == 31 {
                    0
                } else {
                    registers[destination]
                };
                let cell = writable_slice(address, width, &mut threads, &mut heap, &mut data)
                    .ok_or_else(|| {
                        format!("Guest exclusive write outside writable memory at {address:#x}.")
                    })?;
                cell.copy_from_slice(&value.to_le_bytes()[..width]);
                if status != 31 {
                    registers[status] = 0;
                }
            }
            // CAS / CASA / CASL / CASAL in single-threaded guest.
            Opcode::CompareAndSwap => {
                let width = 1_usize << ((instruction >> 30) & 3);
                let address = if source == 31 { sp } else { registers[source] };
                let rs = ((instruction >> 16) & 31) as usize;
                let expected = if rs == 31 { 0 } else { registers[rs] };
                let replacement = if destination == 31 {
                    0
                } else {
                    registers[destination]
                };
                let cell = writable_slice(address, width, &mut threads, &mut heap, &mut data)
                    .ok_or_else(|| {
                        format!("Guest atomic CAS outside writable memory at {address:#x}.")
                    })?;
                let current = load_word(cell, 0, width)?;
                let mask = if width == 8 {
                    u64::MAX
                } else {
                    (1_u64 << (width * 8)) - 1
                };
                if current == (expected & mask) {
                    cell.copy_from_slice(&replacement.to_le_bytes()[..width]);
                }
                if rs != 31 {
                    registers[rs] = current;
                }
            }
            // EXTR (extract register / ROR immediate).
            Opcode::ExtractRegister => {
                let wide = instruction >> 31 == 1;
                let n = (instruction >> 22) & 1 != 0;
                let rm = ((instruction >> 16) & 31) as usize;
                let lsb = (instruction >> 10) & 63;
                if n != wide || (!wide && lsb >= 32) {
                    return Err(format!("Invalid ARM64 EXTR at {current_pc:#x}."));
                }
                let hi = if source == 31 { 0 } else { registers[source] };
                let lo = if rm == 31 { 0 } else { registers[rm] };
                let value = if wide {
                    if lsb == 0 {
                        lo
                    } else {
                        (lo >> lsb) | (hi << (64 - lsb))
                    }
                } else {
                    let lo = lo as u32;
                    let hi = hi as u32;
                    u64::from(if lsb == 0 {
                        lo
                    } else {
                        (lo >> lsb) | (hi << (32 - lsb))
                    })
                };
                if destination != 31 {
                    registers[destination] = value;
                }
            }
            // Move-wide encodings share the halfword immediate.
            Opcode::MoveWide => {
                let shift = ((instruction >> 21) & 3) * 16;
                if instruction >> 31 == 0 && shift >= 32 {
                    return Err(format!(
                        "Invalid 32-bit move-wide instruction at guest address {current_pc:#x}."
                    ));
                }
                if destination != 31 {
                    let immediate = u64::from((instruction >> 5) & 0xffff) << shift;
                    let value = match (instruction >> 29) & 3 {
                        0 => !immediate,                                              // MOVN
                        2 => immediate,                                               // MOVZ
                        3 => registers[destination] & !(0xffff << shift) | immediate, // MOVK
                        _ => {
                            return Err(format!(
                                "Invalid move-wide instruction at {current_pc:#x}."
                            ));
                        }
                    };
                    registers[destination] = if instruction >> 31 == 1 {
                        value
                    } else {
                        u64::from(value as u32)
                    };
                }
            }
            // BR and BLR branch through a register, optionally saving the return address.
            Opcode::BranchRegister => {
                let target = registers[source];
                if instruction & (1 << 21) != 0 {
                    registers[30] = pc;
                }
                pc = target;
            }
            // Conditional select and its increment/invert/negate forms preserve flags.
            Opcode::ConditionalSelect => {
                if destination != 31 {
                    let condition = (instruction >> 12) & 15;
                    let other = ((instruction >> 16) & 31) as usize;
                    let value = if flags.matches(condition) {
                        registers[source]
                    } else {
                        let value = registers[other];
                        match ((instruction >> 29) & 2) | ((instruction >> 10) & 1) {
                            0 => value,
                            1 => value.wrapping_add(1),
                            2 => !value,
                            _ => value.wrapping_neg(),
                        }
                    };
                    registers[destination] = if instruction >> 31 == 1 {
                        value
                    } else {
                        u64::from(value as u32)
                    };
                }
            }
            // TBZ and TBNZ test the bit selected by the split bit-number field.
            Opcode::TestBitBranch => {
                let bit = ((instruction >> 19) & 31) | ((instruction >> 26) & 32);
                let zero = registers[destination] & (1 << bit) == 0;
                if zero == (instruction & (1 << 24) == 0) {
                    let displacement = ((((instruction >> 5) & 0x3fff) as i32) << 18 >> 18) * 4;
                    pc = current_pc.wrapping_add_signed(i64::from(displacement));
                }
            }
            // ADR and ADRP use a signed 21-bit immediate split across two fields.
            Opcode::Address => {
                let immediate = ((instruction >> 5) & 0x7ffff) << 2 | ((instruction >> 29) & 3);
                let displacement = i64::from((immediate as i32) << 11 >> 11);
                if destination != 31 {
                    registers[destination] = if instruction >> 31 == 1 {
                        (current_pc & !0xfff).wrapping_add_signed(displacement << 12)
                    } else {
                        current_pc.wrapping_add_signed(displacement)
                    };
                }
            }
            // 32/64-bit LDP/STP with signed offset or pre/post-index writeback (and LDNP/STNP).
            Opcode::LoadStorePair => {
                let width = if instruction >> 31 == 1 { 8 } else { 4 };
                let pair_width = width * 2;
                let mode = (instruction >> 23) & 3;
                let load = instruction & (1 << 22) != 0;
                let second = ((instruction >> 10) & 31) as usize;
                let immediate = ((instruction >> 15) & 0x7f) as i8;
                let displacement = i64::from(immediate << 1 >> 1) * width as i64;
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                if (load && destination == second)
                    || (mode != 2 && source != 31 && [destination, second].contains(&source))
                {
                    return Err(format!(
                        "Unpredictable ARM64 register overlap at {current_pc:#x}."
                    ));
                }
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                if pointer_import_bloom.may_overlap(
                    address.saturating_sub(7),
                    address.saturating_add(pair_width as u64 - 1),
                ) && pointer_imports
                    .range(
                        address.saturating_sub(7)..=address.saturating_add(pair_width as u64 - 1),
                    )
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest pair access intersects an iOS pointer import at {address:#x}."
                    ));
                }
                if load {
                    let first_bytes = fast_read_bytes(
                        address,
                        width,
                        current_tid,
                        &mut last_data_read,
                        &text,
                        &threads,
                        &heap,
                        &data,
                    )
                    .ok_or_else(|| {
                        format!("Guest pair read outside mapped memory at {address:#x}.")
                    })?;
                    let first_value = load_word(first_bytes, 0, width)?;
                    let second_addr = address.wrapping_add(width as u64);
                    let second_bytes = fast_read_bytes(
                        second_addr,
                        width,
                        current_tid,
                        &mut last_data_read,
                        &text,
                        &threads,
                        &heap,
                        &data,
                    )
                    .ok_or_else(|| {
                        format!("Guest pair read outside mapped memory at {second_addr:#x}.")
                    })?;
                    let second_value = load_word(second_bytes, 0, width)?;
                    if destination != 31 {
                        registers[destination] = first_value;
                    }
                    if second != 31 {
                        registers[second] = second_value;
                    }
                } else {
                    fast_writable_slice(
                        address,
                        width,
                        current_tid,
                        &mut last_data_write,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or_else(|| {
                        format!("Guest pair write outside writable memory at {address:#x}.")
                    })?
                    .copy_from_slice(&registers[destination].to_le_bytes()[..width]);
                    let second_addr = address.wrapping_add(width as u64);
                    fast_writable_slice(
                        second_addr,
                        width,
                        current_tid,
                        &mut last_data_write,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or_else(|| {
                        format!("Guest pair write outside writable memory at {second_addr:#x}.")
                    })?
                    .copy_from_slice(&registers[second].to_le_bytes()[..width]);
                }
                if mode & 1 != 0 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // SIMD/FP pair loads and stores (LDP/STP/LDNP/STNP for S/D/Q).
            Opcode::SimdLoadStorePair => {
                let width = match (instruction >> 30) & 3 {
                    0 => 4,
                    1 => 8,
                    2 => 16,
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                };
                let pair_width = width * 2;
                let mode = (instruction >> 23) & 3;
                let load = instruction & (1 << 22) != 0;
                let second = ((instruction >> 10) & 31) as usize;
                let immediate = ((instruction >> 15) & 0x7f) as i8;
                let displacement = i64::from(immediate << 1 >> 1) * width as i64;
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                if pointer_import_bloom.may_overlap(
                    address.saturating_sub(7),
                    address.saturating_add(pair_width as u64 - 1),
                ) && pointer_imports
                    .range(
                        address.saturating_sub(7)..=address.saturating_add(pair_width as u64 - 1),
                    )
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest SIMD pair access intersects an iOS pointer import at {address:#x}."
                    ));
                }
                if load {
                    let bytes = fast_read_bytes(
                        address,
                        pair_width,
                        current_tid,
                        &mut last_data_read,
                        &text,
                        &threads,
                        &heap,
                        &data,
                    )
                    .ok_or_else(|| {
                        format!("Guest SIMD pair read outside mapped memory at {address:#x}.")
                    })?;
                    vectors[destination] = [0; 16];
                    vectors[destination][..width].copy_from_slice(&bytes[..width]);
                    vectors[second] = [0; 16];
                    vectors[second][..width].copy_from_slice(&bytes[width..pair_width]);
                } else {
                    let bytes = fast_writable_slice(
                        address,
                        pair_width,
                        current_tid,
                        &mut last_data_write,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or_else(|| {
                        format!("Guest SIMD pair write outside writable memory at {address:#x}.")
                    })?;
                    bytes[..width].copy_from_slice(&vectors[destination][..width]);
                    bytes[width..pair_width].copy_from_slice(&vectors[second][..width]);
                }
                if mode & 1 != 0 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // BFM / SBFM / UBFM cover shifts, extensions and bitfield extract/insert aliases.
            Opcode::Bitfield => {
                let wide = instruction >> 31 == 1;
                let opc = (instruction >> 29) & 3;
                let rotate = (instruction >> 16) & 63;
                let end = (instruction >> 10) & 63;
                let width = if wide { 64 } else { 32 };
                if end >= width || rotate >= width || ((instruction >> 22) & 1 != 0) != wide {
                    return Err(format!("Invalid ARM64 bitfield form at {current_pc:#x}."));
                }
                let src = if source == 31 { 0 } else { registers[source] };
                let value = if opc == 1 {
                    // BFM: insert bitfield into existing destination.
                    let dst = if destination == 31 {
                        0
                    } else {
                        registers[destination]
                    };
                    if end >= rotate {
                        let bits = end - rotate + 1;
                        let mask = if bits == 64 {
                            u64::MAX
                        } else {
                            (1_u64 << bits) - 1
                        };
                        (dst & !mask) | ((src >> rotate) & mask)
                    } else {
                        let bits = end + 1;
                        let left_shift = width - rotate;
                        let mask = ((1_u64 << bits) - 1) << left_shift;
                        (dst & !mask) | ((src << left_shift) & mask)
                    }
                } else {
                    let (field, bits, left_shift) = if end >= rotate {
                        (src >> rotate, end - rotate + 1, 0)
                    } else {
                        (src, end + 1, width - rotate)
                    };
                    let trim = 64 - bits;
                    let field = if opc == 0 {
                        (((field << trim) as i64) >> trim) as u64
                    } else {
                        (field << trim) >> trim
                    };
                    field << left_shift
                };
                if destination != 31 {
                    registers[destination] = if wide { value } else { u64::from(value as u32) };
                }
            }
            // ADD/SUB extended register.
            Opcode::AddSubExtendedRegister => {
                let wide = instruction >> 31 == 1;
                let sub = instruction & (1 << 30) != 0;
                let set_flags = instruction & (1 << 29) != 0;
                let rm = ((instruction >> 16) & 31) as usize;
                let option = (instruction >> 13) & 7;
                let shift = (instruction >> 10) & 7;
                if shift > 4 {
                    return Err(format!(
                        "Invalid ARM64 extended register shift at {current_pc:#x}."
                    ));
                }
                let lhs = if source == 31 { sp } else { registers[source] };
                let rhs_raw = if rm == 31 { 0 } else { registers[rm] };
                let rhs = extend_register(rhs_raw, option).wrapping_shl(shift);
                let state = if set_flags {
                    &mut flags
                } else {
                    &mut Flags::default()
                };
                let value = state.arithmetic(lhs, rhs, sub, wide);
                if destination != 31 {
                    registers[destination] = value;
                } else if !set_flags {
                    sp = value;
                }
            }
            // ADD/SUB register with logical or arithmetic shift.
            Opcode::AddSubShiftedRegister => {
                let other = ((instruction >> 16) & 31) as usize;
                let wide = instruction >> 31 == 1;
                let amount = (instruction >> 10) & 63;
                if !wide && amount >= 32 {
                    return Err(format!("Invalid 32-bit ARM64 shift at {current_pc:#x}."));
                }
                let value = registers[other];
                let shifted = match ((instruction >> 22) & 3, wide) {
                    (0, _) => value << amount,
                    (1, true) => value >> amount,
                    (1, false) => u64::from((value as u32) >> amount),
                    (2, true) => ((value as i64) >> amount) as u64,
                    (2, false) => u64::from(((value as i32) >> amount) as u32),
                    _ => {
                        return Err(format!(
                            "Invalid ARM64 arithmetic shift at {current_pc:#x}."
                        ));
                    }
                };
                let set_flags = instruction & (1 << 29) != 0;
                let state = if set_flags {
                    &mut flags
                } else {
                    &mut Flags::default()
                };
                let value = state.arithmetic(
                    registers[source],
                    shifted,
                    instruction & (1 << 30) != 0,
                    wide,
                );
                if destination != 31 {
                    registers[destination] = value;
                }
            }
            // ARMv8.4-RCPC2 unscaled acquire/release loads and stores (STLUR*, LDAPUR*).
            Opcode::LoadStoreRcpc => {
                let size = (instruction >> 30) & 3;
                let width = 1_usize << size;
                let opc = (instruction >> 22) & 3;
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let imm9 = ((instruction >> 12) & 0x1ff) as i16;
                let displacement = i64::from(imm9 << 7 >> 7);
                let address = base.wrapping_add_signed(displacement);
                if opc == 0 {
                    if pointer_import_bloom.may_overlap(
                        address.saturating_sub(7),
                        address.saturating_add(width as u64 - 1),
                    ) && pointer_imports
                        .range(address.saturating_sub(7)..=address.saturating_add(width as u64 - 1))
                        .next()
                        .is_some()
                    {
                        return Err(format!(
                            "Guest write to an iOS pointer import at {address:#x}."
                        ));
                    }
                    let val = if destination == 31 {
                        0
                    } else {
                        registers[destination]
                    };
                    fast_writable_slice(
                        address,
                        width,
                        current_tid,
                        &mut last_data_write,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or_else(|| {
                        format!("Guest write outside writable memory at {address:#x}.")
                    })?
                    .copy_from_slice(&val.to_le_bytes()[..width]);
                } else {
                    let bytes = fast_read_bytes(
                        address,
                        width,
                        current_tid,
                        &mut last_data_read,
                        &text,
                        &threads,
                        &heap,
                        &data,
                    )
                    .ok_or_else(|| {
                        format!("Guest read outside mapped memory at {address:#x}.")
                    })?;
                    let raw = load_word(bytes, 0, width)?;
                    if destination != 31 {
                        registers[destination] = match (opc, width) {
                            (1, _) => raw,
                            (2, 1) => (raw as u8 as i8 as i64) as u64,
                            (2, 2) => (raw as u16 as i16 as i64) as u64,
                            (2, 4) => (raw as u32 as i32 as i64) as u64,
                            (3, 1) => u64::from(raw as u8 as i8 as i32 as u32),
                            (3, 2) => u64::from(raw as u16 as i16 as i32 as u32),
                            _ => raw,
                        };
                    }
                }
            }
            // Halfword loads/stores (STRH, LDRH, LDRSH, STURH, LDURH, pre/post-index, reg-offset, ordered).
            Opcode::LoadStoreHalfword => {
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let acquire = instruction & 0xffff_fc00 == 0x78bf_c000;
                let ordered = matches!(instruction & 0xffff_fc00, 0x489f_fc00 | 0x48df_fc00);
                let reg_off = !acquire
                    && !ordered
                    && instruction & (1 << 24) == 0
                    && instruction & (1 << 21) != 0;
                let (displacement, mode) = if acquire || ordered {
                    (0_i64, 0_u32)
                } else if reg_off {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let option = (instruction >> 13) & 7;
                    let scale = u32::from(instruction & (1 << 12) != 0);
                    let idx = extend_register(if rm == 31 { 0 } else { registers[rm] }, option);
                    ((idx << scale) as i64, 0)
                } else if instruction & (1 << 24) != 0 {
                    (i64::from((instruction >> 10) & 0xfff) * 2, 0)
                } else {
                    let imm = ((instruction >> 12) & 0x1ff) as i16;
                    (i64::from(imm << 7 >> 7), (instruction >> 10) & 3)
                };
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                let opc = if acquire {
                    1
                } else if ordered {
                    u32::from(instruction & (1 << 22) != 0)
                } else {
                    (instruction >> 22) & 3
                };
                if opc == 0 {
                    if pointer_import_bloom
                        .may_overlap(address.saturating_sub(7), address.saturating_add(1))
                        && pointer_imports
                            .range(address.saturating_sub(7)..=address.saturating_add(1))
                            .next()
                            .is_some()
                    {
                        return Err(format!(
                            "Guest write to an iOS pointer import at {address:#x}."
                        ));
                    }
                    let val = if destination == 31 {
                        0
                    } else {
                        registers[destination] as u16
                    };
                    fast_writable_slice(
                        address,
                        2,
                        current_tid,
                        &mut last_data_write,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or_else(|| {
                        format!("Guest write outside writable memory at {address:#x}.")
                    })?
                    .copy_from_slice(&val.to_le_bytes());
                } else {
                    let bytes = fast_read_bytes(
                        address,
                        2,
                        current_tid,
                        &mut last_data_read,
                        &text,
                        &threads,
                        &heap,
                        &data,
                    )
                    .ok_or_else(|| {
                        format!("Guest read outside mapped memory at {address:#x}.")
                    })?;
                    let raw = u16::from_le_bytes([bytes[0], bytes[1]]);
                    if destination != 31 {
                        registers[destination] = match opc {
                            1 => u64::from(raw),
                            2 => (raw as i16 as i64) as u64,
                            _ => u64::from(raw as i16 as i32 as u32),
                        };
                    }
                }
                if mode & 1 != 0 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // STRB / STURB / pre-post-index / register-offset / STLRB.
            Opcode::StoreByte => {
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let ordered = instruction & 0xffff_fc00 == 0x089f_fc00;
                let reg_off =
                    !ordered && instruction & (1 << 24) == 0 && instruction & (1 << 21) != 0;
                let (displacement, mode) = if ordered {
                    (0_i64, 0_u32)
                } else if reg_off {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let option = (instruction >> 13) & 7;
                    let idx = extend_register(if rm == 31 { 0 } else { registers[rm] }, option);
                    (idx as i64, 0)
                } else if instruction & (1 << 24) != 0 {
                    (i64::from((instruction >> 10) & 0xfff), 0)
                } else {
                    let imm = ((instruction >> 12) & 0x1ff) as i16;
                    (i64::from(imm << 7 >> 7), (instruction >> 10) & 3)
                };
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                if pointer_import_bloom.may_overlap(address.saturating_sub(7), address)
                    && pointer_imports
                        .range(address.saturating_sub(7)..=address)
                        .next()
                        .is_some()
                {
                    return Err(format!(
                        "Guest write to an iOS pointer import at {address:#x}."
                    ));
                }
                let cell = fast_writable_slice(
                    address,
                    1,
                    current_tid,
                    &mut last_data_write,
                    &mut threads,
                    &mut heap,
                    &mut data,
                )
                .ok_or_else(|| {
                    format!("Guest write outside writable memory at {address:#x}.")
                })?;
                cell[0] = if destination == 31 {
                    0
                } else {
                    registers[destination] as u8
                };
                if mode & 1 != 0 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // Byte loads with unsigned scaled, signed unscaled, pre/post-index, reg-offset, or acquire.
            Opcode::LoadByte => {
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let acquire = matches!(instruction & 0xffff_fc00, 0x38bf_c000 | 0x08df_fc00);
                let reg_off =
                    !acquire && instruction & (1 << 24) == 0 && instruction & (1 << 21) != 0;
                let (displacement, mode) = if acquire {
                    (0_i64, 0_u32)
                } else if reg_off {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let option = (instruction >> 13) & 7;
                    let idx = extend_register(if rm == 31 { 0 } else { registers[rm] }, option);
                    (idx as i64, 0)
                } else if instruction & (1 << 24) != 0 {
                    (i64::from((instruction >> 10) & 0xfff), 0)
                } else {
                    let immediate = ((instruction >> 12) & 0x1ff) as i16;
                    (i64::from(immediate << 7 >> 7), (instruction >> 10) & 3)
                };
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                let value = fast_read_bytes(
                    address,
                    1,
                    current_tid,
                    &mut last_data_read,
                    &text,
                    &threads,
                    &heap,
                    &data,
                )
                .map(|bytes| bytes[0])
                .ok_or_else(|| {
                    format!("Guest read outside mapped memory at {address:#x}.")
                })?;
                if destination != 31 {
                    registers[destination] = match if acquire { 1 } else { (instruction >> 22) & 3 }
                    {
                        1 => u64::from(value),
                        2 => (value as i8 as i64) as u64,
                        _ => u64::from(value as i8 as i32 as u32),
                    };
                }
                if mode & 1 != 0 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // LDRSW loads a 32-bit word and sign-extends to 64 bits (scaled, unscaled, pre/post, reg-offset).
            Opcode::LoadSignedWord => {
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let reg_off = instruction & (1 << 24) == 0 && instruction & (1 << 21) != 0;
                let (displacement, mode) = if reg_off {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let option = (instruction >> 13) & 7;
                    let scale = if instruction & (1 << 12) != 0 { 2 } else { 0 };
                    let idx = extend_register(if rm == 31 { 0 } else { registers[rm] }, option);
                    ((idx << scale) as i64, 0_u32)
                } else if instruction & (1 << 24) != 0 {
                    (i64::from((instruction >> 10) & 0xfff) * 4, 0)
                } else {
                    let imm = ((instruction >> 12) & 0x1ff) as i16;
                    (i64::from(imm << 7 >> 7), (instruction >> 10) & 3)
                };
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                let bytes = fast_read_bytes(
                    address,
                    4,
                    current_tid,
                    &mut last_data_read,
                    &text,
                    &threads,
                    &heap,
                    &data,
                )
                .ok_or_else(|| {
                    format!("Guest read outside mapped memory at {address:#x}.")
                })?;
                let value = u32_at(bytes, 0)? as i32;
                if destination != 31 {
                    registers[destination] = (value as i64) as u64;
                }
                if mode & 1 != 0 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // Scalar FP immediate move (FMOV Sd/Dd, #imm8).
            Opcode::FloatMoveImmediate => {
                let double = (instruction >> 22) & 3 == 1;
                let imm8 = (instruction >> 13) & 0xff;
                let sign = (imm8 >> 7) & 1;
                let exp3 = (imm8 >> 4) & 7;
                let frac4 = imm8 & 15;
                let b = (exp3 >> 2) & 1;
                let not_b = b ^ 1;
                vectors[destination] = [0; 16];
                if double {
                    let exp = (not_b << 10) | (if b == 1 { 0x3fc } else { 0 }) | (exp3 & 3);
                    let bits =
                        (u64::from(sign) << 63) | (u64::from(exp) << 52) | (u64::from(frac4) << 48);
                    vectors[destination][..8].copy_from_slice(&bits.to_le_bytes());
                } else {
                    let exp = (not_b << 7) | (if b == 1 { 0x7c } else { 0 }) | (exp3 & 3);
                    let bits = (sign << 31) | (exp << 23) | (frac4 << 19);
                    vectors[destination][..4].copy_from_slice(&bits.to_le_bytes());
                }
            }
            // Scalar FP 1-source: FMOV, FABS, FNEG, FSQRT, FCVT, FRINT*.
            Opcode::Float1Source => {
                let ftype = (instruction >> 22) & 3;
                let opcode = (instruction >> 15) & 0x3f;
                if ftype > 1 {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                let src_f64 = if ftype == 1 {
                    f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                } else {
                    f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
                };
                vectors[destination] = [0; 16];
                match opcode {
                    4 => {
                        // FCVT Sd, Dn
                        let out = src_f64 as f32;
                        vectors[destination][..4].copy_from_slice(&out.to_le_bytes());
                    }
                    5 => {
                        // FCVT Dd, Sn
                        vectors[destination][..8].copy_from_slice(&src_f64.to_le_bytes());
                    }
                    _ => {
                        let out = match opcode {
                            0 => src_f64,
                            1 => src_f64.abs(),
                            2 => -src_f64,
                            3 => src_f64.sqrt(),
                            8 => src_f64.round_ties_even(),
                            9 => src_f64.ceil(),
                            10 => src_f64.floor(),
                            11 => src_f64.trunc(),
                            12 => src_f64.round(),
                            _ => {
                                return Err(format!(
                                    "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                                ));
                            }
                        };
                        if ftype == 1 {
                            vectors[destination][..8].copy_from_slice(&out.to_le_bytes());
                        } else {
                            vectors[destination][..4].copy_from_slice(&(out as f32).to_le_bytes());
                        }
                    }
                }
            }
            // Scalar FP 2-source: FMUL, FDIV, FADD, FSUB, FMAX, FMIN, FMAXNM, FMINNM.
            Opcode::Float2Source => {
                let ftype = (instruction >> 22) & 3;
                let opcode = (instruction >> 12) & 15;
                let rm = ((instruction >> 16) & 31) as usize;
                if ftype > 1 {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                let a = if ftype == 1 {
                    f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                } else {
                    f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
                };
                let b = if ftype == 1 {
                    f64::from_le_bytes(vectors[rm][..8].try_into().unwrap())
                } else {
                    f64::from(f32::from_le_bytes(vectors[rm][..4].try_into().unwrap()))
                };
                let out = match opcode {
                    0 => a * b,
                    1 => a / b,
                    2 => a + b,
                    3 => a - b,
                    4 | 6 => a.max(b),
                    5 | 7 => a.min(b),
                    8 => -(a * b),
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                };
                vectors[destination] = [0; 16];
                if ftype == 1 {
                    vectors[destination][..8].copy_from_slice(&out.to_le_bytes());
                } else {
                    vectors[destination][..4].copy_from_slice(&(out as f32).to_le_bytes());
                }
            }
            // Scalar FP compare (FCMP / FCMPE).
            Opcode::FloatCompare => {
                let ftype = (instruction >> 22) & 3;
                let rm = ((instruction >> 16) & 31) as usize;
                let with_zero = instruction & 8 != 0;
                if ftype > 1 {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                let a = if ftype == 1 {
                    f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                } else {
                    f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
                };
                let b = if with_zero {
                    0.0
                } else if ftype == 1 {
                    f64::from_le_bytes(vectors[rm][..8].try_into().unwrap())
                } else {
                    f64::from(f32::from_le_bytes(vectors[rm][..4].try_into().unwrap()))
                };
                if a.is_nan() || b.is_nan() {
                    flags.negative = false;
                    flags.zero = false;
                    flags.carry = true;
                    flags.overflow = true;
                } else if a == b {
                    flags.negative = false;
                    flags.zero = true;
                    flags.carry = true;
                    flags.overflow = false;
                } else if a < b {
                    flags.negative = true;
                    flags.zero = false;
                    flags.carry = false;
                    flags.overflow = false;
                } else {
                    flags.negative = false;
                    flags.zero = false;
                    flags.carry = true;
                    flags.overflow = false;
                }
            }
            // Scalar FP conditional compare (FCCMP / FCCMPE).
            Opcode::FloatConditionalCompare => {
                let ftype = (instruction >> 22) & 3;
                let rm = ((instruction >> 16) & 31) as usize;
                let cond = (instruction >> 12) & 15;
                let nzcv = instruction & 15;
                if ftype > 1 {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                if flags.matches(cond) {
                    let (a, b) = if ftype == 1 {
                        (
                            f64::from_le_bytes(vectors[source][..8].try_into().unwrap()),
                            f64::from_le_bytes(vectors[rm][..8].try_into().unwrap()),
                        )
                    } else {
                        (
                            f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap())),
                            f64::from(f32::from_le_bytes(vectors[rm][..4].try_into().unwrap())),
                        )
                    };
                    if a.is_nan() || b.is_nan() {
                        flags.negative = false;
                        flags.zero = false;
                        flags.carry = true;
                        flags.overflow = true;
                    } else if a == b {
                        flags.negative = false;
                        flags.zero = true;
                        flags.carry = true;
                        flags.overflow = false;
                    } else if a < b {
                        flags.negative = true;
                        flags.zero = false;
                        flags.carry = false;
                        flags.overflow = false;
                    } else {
                        flags.negative = false;
                        flags.zero = false;
                        flags.carry = true;
                        flags.overflow = false;
                    }
                } else {
                    flags.negative = nzcv & 8 != 0;
                    flags.zero = nzcv & 4 != 0;
                    flags.carry = nzcv & 2 != 0;
                    flags.overflow = nzcv & 1 != 0;
                }
            }
            // Scalar FP conditional select (FCSEL).
            Opcode::FloatConditionalSelect => {
                let ftype = (instruction >> 22) & 3;
                let cond = (instruction >> 12) & 15;
                let rm = ((instruction >> 16) & 31) as usize;
                let chosen = if flags.matches(cond) { source } else { rm };
                let width = if ftype == 1 { 8 } else { 4 };
                let mut out = [0_u8; 16];
                out[..width].copy_from_slice(&vectors[chosen][..width]);
                vectors[destination] = out;
            }
            // Scalar FP <-> integer conversions and FMOV (general <-> FP).
            Opcode::FloatIntegerConvert => {
                let sf = instruction >> 31 == 1;
                let ftype = (instruction >> 22) & 3;
                let rmode = (instruction >> 19) & 3;
                let opcode = (instruction >> 16) & 7;
                if ftype > 1 {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                match (rmode, opcode) {
                    (0, 2) | (0, 3) => {
                        // SCVTF / UCVTF (int -> float/double)
                        let raw = if source == 31 { 0 } else { registers[source] };
                        let val = match (opcode == 2, sf) {
                            (true, true) => (raw as i64) as f64,
                            (true, false) => f64::from(raw as i32),
                            (false, true) => raw as f64,
                            (false, false) => f64::from(raw as u32),
                        };
                        vectors[destination] = [0; 16];
                        if ftype == 1 {
                            vectors[destination][..8].copy_from_slice(&val.to_le_bytes());
                        } else {
                            vectors[destination][..4].copy_from_slice(&(val as f32).to_le_bytes());
                        }
                    }
                    (0, 6) => {
                        // FMOV GP <- FP
                        if destination != 31 {
                            registers[destination] = if ftype == 1 {
                                u64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                            } else {
                                u64::from(u32::from_le_bytes(
                                    vectors[source][..4].try_into().unwrap(),
                                ))
                            };
                        }
                    }
                    (0, 7) => {
                        // FMOV FP <- GP
                        let raw = if source == 31 { 0 } else { registers[source] };
                        vectors[destination] = [0; 16];
                        if ftype == 1 {
                            vectors[destination][..8].copy_from_slice(&raw.to_le_bytes());
                        } else {
                            vectors[destination][..4].copy_from_slice(&(raw as u32).to_le_bytes());
                        }
                    }
                    (_, 0 | 1) | (0, 4 | 5) => {
                        // FCVT{N,P,M,Z,A}{S,U} (float/double -> int)
                        let val = if ftype == 1 {
                            f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                        } else {
                            f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
                        };
                        let rounded = if opcode >= 4 {
                            val.round()
                        } else {
                            match rmode {
                                0 => val.round_ties_even(),
                                1 => val.ceil(),
                                2 => val.floor(),
                                _ => val.trunc(),
                            }
                        };
                        let signed = opcode == 0 || opcode == 4;
                        if destination != 31 {
                            registers[destination] = match (signed, sf) {
                                (true, true) => (rounded as i64) as u64,
                                (true, false) => u64::from((rounded as i32) as u32),
                                (false, true) => rounded as u64,
                                (false, false) => u64::from(rounded as u32),
                            };
                        }
                    }
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                }
            }
            // Scalar FP <-> fixed-point conversions (SCVTF/UCVTF/FCVTZS/FCVTZU with fbits).
            Opcode::FloatFixedPointConvert => {
                let sf = instruction >> 31 == 1;
                let ftype = (instruction >> 22) & 3;
                let rmode = (instruction >> 19) & 3;
                let opcode = (instruction >> 16) & 7;
                let scale = (instruction >> 10) & 0x3f;
                let fbits = 64_i32 - scale as i32;
                if ftype > 1 || fbits <= 0 {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                let factor = (2.0_f64).powi(fbits);
                match (rmode, opcode) {
                    (0, 2) | (0, 3) => {
                        let raw = if source == 31 { 0 } else { registers[source] };
                        let val = match (opcode == 2, sf) {
                            (true, true) => (raw as i64) as f64,
                            (true, false) => f64::from(raw as i32),
                            (false, true) => raw as f64,
                            (false, false) => f64::from(raw as u32),
                        } / factor;
                        vectors[destination] = [0; 16];
                        if ftype == 1 {
                            vectors[destination][..8].copy_from_slice(&val.to_le_bytes());
                        } else {
                            vectors[destination][..4].copy_from_slice(&(val as f32).to_le_bytes());
                        }
                    }
                    (3, 0) | (3, 1) => {
                        let val = if ftype == 1 {
                            f64::from_le_bytes(vectors[source][..8].try_into().unwrap())
                        } else {
                            f64::from(f32::from_le_bytes(vectors[source][..4].try_into().unwrap()))
                        };
                        let scaled = (val * factor).trunc();
                        if destination != 31 {
                            registers[destination] = match (opcode == 0, sf) {
                                (true, true) => (scaled as i64) as u64,
                                (true, false) => u64::from((scaled as i32) as u32),
                                (false, true) => scaled as u64,
                                (false, false) => u64::from(scaled as u32),
                            };
                        }
                    }
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                }
            }
            // SSHL/USHL use a signed 8-bit shift count from each corresponding lane.
            Opcode::SimdVariableShift => {
                let size = (instruction >> 22) & 3;
                let lane_bytes = 1_usize << size;
                let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                if size == 3 && width == 8 {
                    return Err(format!(
                        "Invalid ARM64 SIMD variable shift at {current_pc:#x}."
                    ));
                }
                let unsigned = instruction & (1 << 29) != 0;
                let data = vectors[source];
                let shifts = vectors[((instruction >> 16) & 31) as usize];
                let mut result = [0; 16];
                for offset in (0..width).step_by(lane_bytes) {
                    let value = load_word(&data, offset, lane_bytes)?;
                    let shift = i16::from(shifts[offset] as i8);
                    let shifted = if shift >= 0 {
                        value.checked_shl(shift as u32).unwrap_or(0)
                    } else if unsigned {
                        value.checked_shr((-shift) as u32).unwrap_or(0)
                    } else {
                        let extend = 64 - lane_bytes * 8;
                        let signed = ((value << extend) as i64) >> extend;
                        (signed >> (-shift).min(63)) as u64
                    };
                    result[offset..offset + lane_bytes]
                        .copy_from_slice(&shifted.to_le_bytes()[..lane_bytes]);
                }
                vectors[destination] = result;
            }
            // Scalar FP 3-source fused multiply-add: FMADD, FMSUB, FNMADD, FNMSUB.
            Opcode::FloatFusedMultiplyAdd => {
                let ftype = (instruction >> 22) & 3;
                let o1 = (instruction >> 21) & 1;
                let o0 = (instruction >> 15) & 1;
                let rm = ((instruction >> 16) & 31) as usize;
                let ra = ((instruction >> 10) & 31) as usize;
                match ftype {
                    0 => {
                        let a = f32::from_le_bytes(vectors[source][..4].try_into().unwrap());
                        let b = f32::from_le_bytes(vectors[rm][..4].try_into().unwrap());
                        let c = f32::from_le_bytes(vectors[ra][..4].try_into().unwrap());
                        let res = match (o1, o0) {
                            (0, 0) => a.mul_add(b, c),
                            (0, 1) => (-a).mul_add(b, c),
                            (1, 0) => (-a).mul_add(b, -c),
                            _ => a.mul_add(b, -c),
                        };
                        vectors[destination] = [0; 16];
                        vectors[destination][..4].copy_from_slice(&res.to_le_bytes());
                    }
                    1 => {
                        let a = f64::from_le_bytes(vectors[source][..8].try_into().unwrap());
                        let b = f64::from_le_bytes(vectors[rm][..8].try_into().unwrap());
                        let c = f64::from_le_bytes(vectors[ra][..8].try_into().unwrap());
                        let res = match (o1, o0) {
                            (0, 0) => a.mul_add(b, c),
                            (0, 1) => (-a).mul_add(b, c),
                            (1, 0) => (-a).mul_add(b, -c),
                            _ => a.mul_add(b, -c),
                        };
                        vectors[destination] = [0; 16];
                        vectors[destination][..8].copy_from_slice(&res.to_le_bytes());
                    }
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                }
            }
            // Vector FP 2-source: FADD, FSUB, FMUL, FDIV, FMLA, FMLS, FMAX, FMIN, FMAXNM, FMINNM, FCMEQ, FCMGE, FCMGT.
            Opcode::SimdFloat2Source => {
                let wide = instruction & (1 << 30) != 0;
                let doubles = instruction & (1 << 22) != 0;
                let rm = ((instruction >> 16) & 31) as usize;
                let op = instruction & 0xbfa0_fc00;
                if doubles && !wide {
                    return Err(format!("Invalid ARM64 vector FP op at {current_pc:#x}."));
                }
                let lhs = vectors[source];
                let rhs = vectors[rm];
                let acc = vectors[destination];
                let mut out = [0_u8; 16];
                if doubles {
                    for lane in 0..2 {
                        let off = lane * 8;
                        let a = f64::from_le_bytes(lhs[off..off + 8].try_into().unwrap());
                        let b = f64::from_le_bytes(rhs[off..off + 8].try_into().unwrap());
                        let d = f64::from_le_bytes(acc[off..off + 8].try_into().unwrap());
                        match op {
                            0x0e20_e400 | 0x2e20_e400 | 0x2ea0_e400 => {
                                let matched = match op {
                                    0x0e20_e400 => a == b,
                                    0x2e20_e400 => a >= b,
                                    _ => a > b,
                                };
                                if matched {
                                    out[off..off + 8].fill(0xff);
                                }
                            }
                            _ => {
                                let res = match op {
                                    0x0e20_d400 => a + b,
                                    0x0ea0_d400 => a - b,
                                    0x2e20_dc00 => a * b,
                                    0x2e20_fc00 => a / b,
                                    0x0e20_cc00 => a.mul_add(b, d),
                                    0x0ea0_cc00 => (-a).mul_add(b, d),
                                    0x0e20_f400 => {
                                        if a.is_nan() || b.is_nan() {
                                            f64::NAN
                                        } else {
                                            a.max(b)
                                        }
                                    }
                                    0x0ea0_f400 => {
                                        if a.is_nan() || b.is_nan() {
                                            f64::NAN
                                        } else {
                                            a.min(b)
                                        }
                                    }
                                    0x0e20_c400 => a.max(b),
                                    _ => a.min(b),
                                };
                                out[off..off + 8].copy_from_slice(&res.to_le_bytes());
                            }
                        }
                    }
                } else {
                    let count = if wide { 4 } else { 2 };
                    for lane in 0..count {
                        let off = lane * 4;
                        let a = f32::from_le_bytes(lhs[off..off + 4].try_into().unwrap());
                        let b = f32::from_le_bytes(rhs[off..off + 4].try_into().unwrap());
                        let d = f32::from_le_bytes(acc[off..off + 4].try_into().unwrap());
                        match op {
                            0x0e20_e400 | 0x2e20_e400 | 0x2ea0_e400 => {
                                let matched = match op {
                                    0x0e20_e400 => a == b,
                                    0x2e20_e400 => a >= b,
                                    _ => a > b,
                                };
                                if matched {
                                    out[off..off + 4].fill(0xff);
                                }
                            }
                            _ => {
                                let res = match op {
                                    0x0e20_d400 => a + b,
                                    0x0ea0_d400 => a - b,
                                    0x2e20_dc00 => a * b,
                                    0x2e20_fc00 => a / b,
                                    0x0e20_cc00 => a.mul_add(b, d),
                                    0x0ea0_cc00 => (-a).mul_add(b, d),
                                    0x0e20_f400 => {
                                        if a.is_nan() || b.is_nan() {
                                            f32::NAN
                                        } else {
                                            a.max(b)
                                        }
                                    }
                                    0x0ea0_f400 => {
                                        if a.is_nan() || b.is_nan() {
                                            f32::NAN
                                        } else {
                                            a.min(b)
                                        }
                                    }
                                    0x0e20_c400 => a.max(b),
                                    _ => a.min(b),
                                };
                                out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                            }
                        }
                    }
                }
                vectors[destination] = out;
            }
            // Vector FP 1-source: FABS, FNEG, FSQRT.
            Opcode::SimdFloat1Source => {
                let wide = instruction & (1 << 30) != 0;
                let doubles = instruction & (1 << 22) != 0;
                let op = instruction & 0xbfbf_fc00;
                if doubles && !wide {
                    return Err(format!("Invalid ARM64 vector FP unary op at {current_pc:#x}."));
                }
                let src = vectors[source];
                let mut out = [0_u8; 16];
                if doubles {
                    for lane in 0..2 {
                        let off = lane * 8;
                        let a = f64::from_le_bytes(src[off..off + 8].try_into().unwrap());
                        let res = match op {
                            0x0ea0_f800 => a.abs(),
                            0x2ea0_f800 => -a,
                            _ => a.sqrt(),
                        };
                        out[off..off + 8].copy_from_slice(&res.to_le_bytes());
                    }
                } else {
                    let count = if wide { 4 } else { 2 };
                    for lane in 0..count {
                        let off = lane * 4;
                        let a = f32::from_le_bytes(src[off..off + 4].try_into().unwrap());
                        let res = match op {
                            0x0ea0_f800 => a.abs(),
                            0x2ea0_f800 => -a,
                            _ => a.sqrt(),
                        };
                        out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                    }
                }
                vectors[destination] = out;
            }
            // Vector FP narrow/widen: FCVTN/FCVTN2 (2d -> 2s), FCVTL/FCVTL2 (2s -> 2d).
            Opcode::SimdFloatResize => {
                let wide = instruction & (1 << 30) != 0;
                let sz = instruction & (1 << 22) != 0;
                let widen = instruction & (1 << 12) != 0;
                if !sz {
                    return Err(format!(
                        "Unsupported ARM64 half-precision FCVT opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                let src = vectors[source];
                if widen {
                    let base = if wide { 8 } else { 0 };
                    let mut out = [0_u8; 16];
                    for lane in 0..2 {
                        let v = f32::from_le_bytes(
                            src[base + lane * 4..base + lane * 4 + 4].try_into().unwrap(),
                        );
                        out[lane * 8..lane * 8 + 8].copy_from_slice(&f64::from(v).to_le_bytes());
                    }
                    vectors[destination] = out;
                } else {
                    let mut out = if wide { vectors[destination] } else { [0_u8; 16] };
                    let dst_base = if wide { 8 } else { 0 };
                    for lane in 0..2 {
                        let v = f64::from_le_bytes(src[lane * 8..lane * 8 + 8].try_into().unwrap());
                        out[dst_base + lane * 4..dst_base + lane * 4 + 4]
                            .copy_from_slice(&(v as f32).to_le_bytes());
                    }
                    vectors[destination] = out;
                }
            }
            // Vector SCVTF / UCVTF (int -> float) and FCVTZS / FCVTZU (float -> int).
            Opcode::SimdFloatIntegerConvert => {
                let wide = instruction & (1 << 30) != 0;
                let unsigned = instruction & (1 << 29) != 0;
                let doubles = instruction & (1 << 22) != 0;
                let to_int = instruction & (1 << 23) != 0;
                if doubles && !wide {
                    return Err(format!(
                        "Invalid ARM64 vector FP convert at {current_pc:#x}."
                    ));
                }
                let src = vectors[source];
                let mut out = [0_u8; 16];
                if doubles {
                    for lane in 0..2 {
                        let off = lane * 8;
                        let bits = u64::from_le_bytes(src[off..off + 8].try_into().unwrap());
                        let res = if to_int {
                            let f = f64::from_bits(bits);
                            if unsigned {
                                if f.is_nan() || f <= 0.0 {
                                    0_u64
                                } else if f >= u64::MAX as f64 {
                                    u64::MAX
                                } else {
                                    f as u64
                                }
                            } else if f.is_nan() {
                                0_u64
                            } else if f <= i64::MIN as f64 {
                                i64::MIN as u64
                            } else if f >= i64::MAX as f64 {
                                i64::MAX as u64
                            } else {
                                (f as i64) as u64
                            }
                        } else if unsigned {
                            (bits as f64).to_bits()
                        } else {
                            ((bits as i64) as f64).to_bits()
                        };
                        out[off..off + 8].copy_from_slice(&res.to_le_bytes());
                    }
                } else {
                    let count = if wide { 4 } else { 2 };
                    for lane in 0..count {
                        let off = lane * 4;
                        let bits = u32::from_le_bytes(src[off..off + 4].try_into().unwrap());
                        let res = if to_int {
                            let f = f32::from_bits(bits);
                            if unsigned {
                                if f.is_nan() || f <= 0.0 {
                                    0_u32
                                } else if f >= u32::MAX as f32 {
                                    u32::MAX
                                } else {
                                    f as u32
                                }
                            } else if f.is_nan() {
                                0_u32
                            } else if f <= i32::MIN as f32 {
                                i32::MIN as u32
                            } else if f >= i32::MAX as f32 {
                                i32::MAX as u32
                            } else {
                                (f as i32) as u32
                            }
                        } else if unsigned {
                            (bits as f32).to_bits()
                        } else {
                            ((bits as i32) as f32).to_bits()
                        };
                        out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                    }
                }
                vectors[destination] = out;
            }
            // Vector FRINT{N,A,M,P,Z,I,X}.
            Opcode::SimdFloatRound => {
                let wide = instruction & (1 << 30) != 0;
                let u_bit = (instruction >> 29) & 1;
                let o2_bit = (instruction >> 23) & 1;
                let doubles = instruction & (1 << 22) != 0;
                let op_bit = (instruction >> 12) & 1;
                if doubles && !wide {
                    return Err(format!("Invalid ARM64 vector FRINT at {current_pc:#x}."));
                }
                let src = vectors[source];
                let mut out = [0_u8; 16];
                let round64 = |v: f64| match (u_bit, o2_bit, op_bit) {
                    (0, 0, 0) => v.round_ties_even(), // FRINTN
                    (0, 0, 1) => v.floor(),           // FRINTM
                    (0, 1, 0) => v.ceil(),            // FRINTP
                    (0, 1, 1) => v.trunc(),           // FRINTZ
                    (1, 0, 0) => v.round(),           // FRINTA
                    _ => v.round_ties_even(),         // FRINTX / FRINTI
                };
                if doubles {
                    for lane in 0..2 {
                        let off = lane * 8;
                        let v = f64::from_le_bytes(src[off..off + 8].try_into().unwrap());
                        out[off..off + 8].copy_from_slice(&round64(v).to_le_bytes());
                    }
                } else {
                    let count = if wide { 4 } else { 2 };
                    for lane in 0..count {
                        let off = lane * 4;
                        let v = f32::from_le_bytes(src[off..off + 4].try_into().unwrap());
                        let r = round64(f64::from(v)) as f32;
                        out[off..off + 4].copy_from_slice(&r.to_le_bytes());
                    }
                }
                vectors[destination] = out;
            }
            // AdvSIMD vector/scalar FP multiply by indexed element: FMUL, FMULX, FMLA, FMLS.
            Opcode::SimdFloatIndexedMultiply => {
                let scalar = instruction & (1 << 28) != 0;
                let wide = instruction & (1 << 30) != 0;
                let u_bit = instruction & (1 << 29) != 0;
                let doubles = instruction & (1 << 22) != 0;
                let l_bit = (instruction >> 21) & 1;
                let m_bit = (instruction >> 20) & 1;
                let h_bit = (instruction >> 11) & 1;
                let rm = (((m_bit << 4) | ((instruction >> 16) & 15)) & 31) as usize;
                let opcode = (instruction >> 12) & 15;
                if !scalar && doubles && !wide {
                    return Err(format!(
                        "Invalid ARM64 FP multiply-by-element at {current_pc:#x}."
                    ));
                }
                let lhs = vectors[source];
                let rhs = vectors[rm];
                let acc = vectors[destination];
                let mut out = [0_u8; 16];
                if doubles {
                    let elem_idx = h_bit as usize;
                    let elem = f64::from_le_bytes(
                        rhs[elem_idx * 8..elem_idx * 8 + 8].try_into().unwrap(),
                    );
                    let count = if scalar { 1 } else { 2 };
                    for lane in 0..count {
                        let off = lane * 8;
                        let a = f64::from_le_bytes(lhs[off..off + 8].try_into().unwrap());
                        let d = f64::from_le_bytes(acc[off..off + 8].try_into().unwrap());
                        let res = match (u_bit, opcode) {
                            (false, 0x1) => a.mul_add(elem, d), // FMLA
                            (false, 0x5) => (-a).mul_add(elem, d), // FMLS
                            (true, 0x9) => {
                                // FMULX
                                if (a == 0.0 && elem.is_infinite())
                                    || (elem == 0.0 && a.is_infinite())
                                {
                                    2.0_f64.copysign(a * elem)
                                } else {
                                    a * elem
                                }
                            }
                            _ => a * elem, // FMUL
                        };
                        out[off..off + 8].copy_from_slice(&res.to_le_bytes());
                    }
                } else {
                    let elem_idx = ((h_bit << 1) | l_bit) as usize;
                    let elem = f32::from_le_bytes(
                        rhs[elem_idx * 4..elem_idx * 4 + 4].try_into().unwrap(),
                    );
                    let count = if scalar {
                        1
                    } else if wide {
                        4
                    } else {
                        2
                    };
                    for lane in 0..count {
                        let off = lane * 4;
                        let a = f32::from_le_bytes(lhs[off..off + 4].try_into().unwrap());
                        let d = f32::from_le_bytes(acc[off..off + 4].try_into().unwrap());
                        let res = match (u_bit, opcode) {
                            (false, 0x1) => a.mul_add(elem, d), // FMLA
                            (false, 0x5) => (-a).mul_add(elem, d), // FMLS
                            (true, 0x9) => {
                                if (a == 0.0 && elem.is_infinite())
                                    || (elem == 0.0 && a.is_infinite())
                                {
                                    2.0_f32.copysign(a * elem)
                                } else {
                                    a * elem
                                }
                            }
                            _ => a * elem, // FMUL
                        };
                        out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                    }
                }
                vectors[destination] = out;
            }
            // AdvSIMD vector integer multiply by indexed element: MUL, MLA, MLS (16/32-bit).
            Opcode::SimdIntegerIndexedMultiply => {
                let wide = instruction & (1 << 30) != 0;
                let size = (instruction >> 22) & 3;
                let l_bit = (instruction >> 21) & 1;
                let m_bit = (instruction >> 20) & 1;
                let h_bit = (instruction >> 11) & 1;
                let opcode = (instruction >> 12) & 15;
                let lhs = vectors[source];
                let acc = vectors[destination];
                let mut out = [0_u8; 16];
                if size == 1 {
                    let rm = ((instruction >> 16) & 15) as usize;
                    let elem_idx = ((h_bit << 2) | (l_bit << 1) | m_bit) as usize;
                    let rhs = vectors[rm];
                    let elem = u16::from_le_bytes(
                        rhs[elem_idx * 2..elem_idx * 2 + 2].try_into().unwrap(),
                    );
                    let count = if wide { 8 } else { 4 };
                    for lane in 0..count {
                        let off = lane * 2;
                        let a = u16::from_le_bytes(lhs[off..off + 2].try_into().unwrap());
                        let d = u16::from_le_bytes(acc[off..off + 2].try_into().unwrap());
                        let prod = a.wrapping_mul(elem);
                        let res = match opcode {
                            0x0 => d.wrapping_add(prod),
                            0x4 => d.wrapping_sub(prod),
                            _ => prod,
                        };
                        out[off..off + 2].copy_from_slice(&res.to_le_bytes());
                    }
                } else {
                    let rm = (((m_bit << 4) | ((instruction >> 16) & 15)) & 31) as usize;
                    let elem_idx = ((h_bit << 1) | l_bit) as usize;
                    let rhs = vectors[rm];
                    let elem = u32::from_le_bytes(
                        rhs[elem_idx * 4..elem_idx * 4 + 4].try_into().unwrap(),
                    );
                    let count = if wide { 4 } else { 2 };
                    for lane in 0..count {
                        let off = lane * 4;
                        let a = u32::from_le_bytes(lhs[off..off + 4].try_into().unwrap());
                        let d = u32::from_le_bytes(acc[off..off + 4].try_into().unwrap());
                        let prod = a.wrapping_mul(elem);
                        let res = match opcode {
                            0x0 => d.wrapping_add(prod),
                            0x4 => d.wrapping_sub(prod),
                            _ => prod,
                        };
                        out[off..off + 4].copy_from_slice(&res.to_le_bytes());
                    }
                }
                vectors[destination] = out;
            }
            // Scalar and vector FABD (floating-point absolute difference).
            Opcode::SimdFloatAbsoluteDifference => {
                let scalar = instruction & (1 << 28) != 0;
                let wide = instruction & (1 << 30) != 0;
                let doubles = instruction & (1 << 22) != 0;
                let rm = ((instruction >> 16) & 31) as usize;
                if !scalar && doubles && !wide {
                    return Err(format!("Invalid ARM64 FABD at {current_pc:#x}."));
                }
                let lhs = vectors[source];
                let rhs = vectors[rm];
                let mut result = [0_u8; 16];
                if doubles {
                    let count = if scalar { 1 } else { 2 };
                    for lane in 0..count {
                        let off = lane * 8;
                        let a = f64::from_le_bytes(lhs[off..off + 8].try_into().unwrap());
                        let b = f64::from_le_bytes(rhs[off..off + 8].try_into().unwrap());
                        result[off..off + 8].copy_from_slice(&(a - b).abs().to_le_bytes());
                    }
                } else {
                    let count = if scalar {
                        1
                    } else if wide {
                        4
                    } else {
                        2
                    };
                    for lane in 0..count {
                        let off = lane * 4;
                        let a = f32::from_le_bytes(lhs[off..off + 4].try_into().unwrap());
                        let b = f32::from_le_bytes(rhs[off..off + 4].try_into().unwrap());
                        result[off..off + 4].copy_from_slice(&(a - b).abs().to_le_bytes());
                    }
                }
                vectors[destination] = result;
            }
            // ADDP Dd, Vn.2D adds both input lanes into one scalar.
            Opcode::SimdScalarAddPair => {
                let low = u64_at(&vectors[source], 0)?;
                let high = u64_at(&vectors[source], 8)?;
                vectors[destination] = [0; 16];
                vectors[destination][..8].copy_from_slice(&low.wrapping_add(high).to_le_bytes());
            }
            // NEON permute: UZP1, TRN1, ZIP1, UZP2, TRN2, ZIP2.
            Opcode::SimdPermute => {
                let wide = instruction & (1 << 30) != 0;
                let size = (instruction >> 22) & 3;
                let lane_bytes = 1_usize << size;
                let width = if wide { 16 } else { 8 };
                if size == 3 && !wide {
                    return Err(format!(
                        "Invalid ARM64 SIMD permute {instruction:#010x} at {current_pc:#x}."
                    ));
                }
                let lanes = width / lane_bytes;
                let rm = ((instruction >> 16) & 31) as usize;
                let op = (instruction >> 12) & 7;
                let a = vectors[source];
                let b = vectors[rm];
                let mut out = [0_u8; 16];
                let mut concat = [0_u8; 32];
                concat[..width].copy_from_slice(&a[..width]);
                concat[width..width * 2].copy_from_slice(&b[..width]);
                for i in 0..lanes {
                    let dst = &mut out[i * lane_bytes..(i + 1) * lane_bytes];
                    match op {
                        1 => {
                            // UZP1: even lanes of concat(a, b)
                            let src_lane = i * 2;
                            dst.copy_from_slice(
                                &concat[src_lane * lane_bytes..(src_lane + 1) * lane_bytes],
                            );
                        }
                        5 => {
                            // UZP2: odd lanes of concat(a, b)
                            let src_lane = i * 2 + 1;
                            dst.copy_from_slice(
                                &concat[src_lane * lane_bytes..(src_lane + 1) * lane_bytes],
                            );
                        }
                        2 => {
                            // TRN1: even lanes interleaved
                            let pair = (i / 2) * 2;
                            let src = if i & 1 == 0 { &a } else { &b };
                            dst.copy_from_slice(&src[pair * lane_bytes..(pair + 1) * lane_bytes]);
                        }
                        6 => {
                            // TRN2: odd lanes interleaved
                            let pair = (i / 2) * 2 + 1;
                            let src = if i & 1 == 0 { &a } else { &b };
                            dst.copy_from_slice(&src[pair * lane_bytes..(pair + 1) * lane_bytes]);
                        }
                        3 => {
                            // ZIP1: lower half interleaved
                            let idx = i / 2;
                            let src = if i & 1 == 0 { &a } else { &b };
                            dst.copy_from_slice(&src[idx * lane_bytes..(idx + 1) * lane_bytes]);
                        }
                        _ => {
                            // ZIP2: upper half interleaved
                            let idx = lanes / 2 + i / 2;
                            let src = if i & 1 == 0 { &a } else { &b };
                            dst.copy_from_slice(&src[idx * lane_bytes..(idx + 1) * lane_bytes]);
                        }
                    }
                }
                vectors[destination] = out;
            }
            // Vector across-lanes min/max: SMAXV, UMAXV, SMINV, UMINV.
            Opcode::SimdReduceMinMax => {
                let wide = instruction & (1 << 30) != 0;
                let unsigned = instruction & (1 << 29) != 0;
                let size = (instruction >> 22) & 3;
                let is_min = instruction & (1 << 16) != 0;
                if size == 3 || (size == 2 && !wide) {
                    return Err(format!(
                        "Invalid ARM64 SIMD across-lanes min/max at {current_pc:#x}."
                    ));
                }
                let lane_bytes = 1_usize << size;
                let total_bytes = if wide { 16 } else { 8 };
                let src = vectors[source];
                let mut best = load_word(&src, 0, lane_bytes)?;
                for off in (lane_bytes..total_bytes).step_by(lane_bytes) {
                    let cur = load_word(&src, off, lane_bytes)?;
                    let better = if unsigned {
                        if is_min { cur < best } else { cur > best }
                    } else {
                        let ext = 64 - lane_bytes * 8;
                        let sc = ((cur << ext) as i64) >> ext;
                        let sb = ((best << ext) as i64) >> ext;
                        if is_min { sc < sb } else { sc > sb }
                    };
                    if better {
                        best = cur;
                    }
                }
                vectors[destination] = [0; 16];
                vectors[destination][..lane_bytes]
                    .copy_from_slice(&best.to_le_bytes()[..lane_bytes]);
            }
            // REV16/REV32/REV64 reverse lane order within each fixed-width group.
            Opcode::SimdReverse => {
                let group_bytes = match instruction & 0xbf3f_fc00 {
                    0x0e20_1800 => 2,
                    0x2e20_0800 => 4,
                    _ => 8,
                };
                let lane_bytes = 1_usize << ((instruction >> 22) & 3);
                if lane_bytes >= group_bytes {
                    return Err(format!("Invalid ARM64 vector reversal at {current_pc:#x}."));
                }
                let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                let input = vectors[source];
                let mut result = [0; 16];
                for (dst, src) in result[..width]
                    .chunks_exact_mut(group_bytes)
                    .zip(input[..width].chunks_exact(group_bytes))
                {
                    for (lane, reversed) in dst
                        .chunks_exact_mut(lane_bytes)
                        .zip(src.chunks_exact(lane_bytes).rev())
                    {
                        lane.copy_from_slice(reversed);
                    }
                }
                vectors[destination] = result;
            }
            // EXT extracts bytes from the concatenated source vectors.
            Opcode::SimdExtract => {
                let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                let offset = ((instruction >> 11) & 15) as usize;
                if offset >= width {
                    return Err(format!(
                        "Invalid ARM64 SIMD extract offset at {current_pc:#x}."
                    ));
                }
                let left = vectors[source];
                let right = vectors[((instruction >> 16) & 31) as usize];
                let mut result = [0; 16];
                let split = width - offset;
                result[..split].copy_from_slice(&left[offset..width]);
                result[split..width].copy_from_slice(&right[..offset]);
                vectors[destination] = result;
            }
            // XTN writes the low bits of each source lane into either half of the destination.
            Opcode::SimdNarrow => {
                let size = (instruction >> 22) & 3;
                if size == 3 {
                    return Err(format!("Invalid ARM64 SIMD narrow at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << size;
                let input = vectors[source];
                let half = if instruction & (1 << 30) != 0 { 8 } else { 0 };
                if half == 0 {
                    vectors[destination][8..].fill(0);
                }
                for offset in (0..8).step_by(lane_bytes) {
                    vectors[destination][half + offset..half + offset + lane_bytes]
                        .copy_from_slice(&input[2 * offset..2 * offset + lane_bytes]);
                }
            }
            // Advanced SIMD shift by immediate (vector & scalar): SHL, SSHR, USHR, SSRA, USRA, SLI, SRI.
            Opcode::SimdShiftImmediate => {
                let scalar = instruction & (1 << 28) != 0;
                let u = instruction & (1 << 29) != 0;
                let q = instruction & (1 << 30) != 0;
                let opcode = (instruction >> 10) & 0x3f;
                let imm = (instruction >> 16) & 0x7f;
                let immh = imm >> 3;
                let esize: u32 = if immh & 8 != 0 {
                    64
                } else if immh & 4 != 0 {
                    32
                } else if immh & 2 != 0 {
                    16
                } else {
                    8
                };
                if (!scalar && esize == 64 && !q) || (opcode == 0x11 && !u) {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                let lane_bytes = (esize / 8) as usize;
                let total_bytes = if scalar {
                    lane_bytes
                } else if q {
                    16
                } else {
                    8
                };
                let src = vectors[source];
                let dst_prev = vectors[destination];
                let mut result = [0_u8; 16];
                let lane_mask = if esize == 64 {
                    u64::MAX
                } else {
                    (1_u64 << esize) - 1
                };
                for offset in (0..total_bytes).step_by(lane_bytes) {
                    let raw = load_word(&src, offset, lane_bytes)?;
                    let prev = load_word(&dst_prev, offset, lane_bytes)?;
                    let out_val = match (opcode, u) {
                        (0x15, false) => {
                            // SHL
                            let shift = imm - esize;
                            (raw << shift) & lane_mask
                        }
                        (0x15, true) => {
                            // SLI
                            let shift = imm - esize;
                            let low_mask = if shift == 0 {
                                0
                            } else {
                                (1_u64 << shift) - 1
                            };
                            ((raw << shift) | (prev & low_mask)) & lane_mask
                        }
                        (0x01, false) => {
                            // SSHR
                            let shift = 2 * esize - imm;
                            let ext = 64 - esize;
                            let signed = ((raw << ext) as i64) >> ext;
                            let shifted = if shift >= 64 {
                                signed >> 63
                            } else {
                                signed >> shift
                            };
                            (shifted as u64) & lane_mask
                        }
                        (0x01, true) => {
                            // USHR
                            let shift = 2 * esize - imm;
                            if shift >= esize {
                                0
                            } else {
                                (raw >> shift) & lane_mask
                            }
                        }
                        (0x05, false) => {
                            // SSRA
                            let shift = 2 * esize - imm;
                            let ext = 64 - esize;
                            let signed = ((raw << ext) as i64) >> ext;
                            let shifted = if shift >= 64 {
                                signed >> 63
                            } else {
                                signed >> shift
                            };
                            prev.wrapping_add(shifted as u64) & lane_mask
                        }
                        (0x05, true) => {
                            // USRA
                            let shift = 2 * esize - imm;
                            let shifted = if shift >= esize { 0 } else { raw >> shift };
                            prev.wrapping_add(shifted) & lane_mask
                        }
                        (0x11, true) => {
                            // SRI
                            let shift = 2 * esize - imm;
                            let shifted = if shift >= esize { 0 } else { raw >> shift };
                            let keep_bits = esize - shift;
                            let high_mask = if keep_bits >= 64 {
                                0
                            } else {
                                lane_mask & !((1_u64 << keep_bits) - 1)
                            };
                            (shifted | (prev & high_mask)) & lane_mask
                        }
                        _ => unreachable!(),
                    };
                    result[offset..offset + lane_bytes]
                        .copy_from_slice(&out_val.to_le_bytes()[..lane_bytes]);
                }
                vectors[destination] = result;
            }
            // SSHLL/USHLL widen lanes from the lower or upper half of the source vector.
            Opcode::SimdShiftWiden => {
                let encoded = (instruction >> 16) & 0x7f;
                let bits = match encoded {
                    8..=15 => 8,
                    16..=31 => 16,
                    32..=63 => 32,
                    _ => {
                        return Err(format!(
                            "Invalid ARM64 SIMD widening shift at {current_pc:#x}."
                        ));
                    }
                };
                let shift = encoded - bits;
                let lane_bytes = (bits / 8) as usize;
                let half = if instruction & (1 << 30) != 0 { 8 } else { 0 };
                let unsigned = instruction & (1 << 29) != 0;
                let input = vectors[source];
                for offset in (0..8).step_by(lane_bytes) {
                    let raw = load_word(&input, half + offset, lane_bytes)?;
                    let extended = if unsigned {
                        raw
                    } else {
                        (((raw << (64 - bits)) as i64) >> (64 - bits)) as u64
                    };
                    let widened = (extended << shift).to_le_bytes();
                    vectors[destination][2 * offset..2 * (offset + lane_bytes)]
                        .copy_from_slice(&widened[..2 * lane_bytes]);
                }
            }
            // SCVTF/UCVTF with an integer source in a SIMD register.
            Opcode::SimdScalarFloatConvert => {
                let scalar = instruction & (1 << 28) != 0;
                let wide = instruction & (1 << 30) != 0;
                let unsigned = instruction & (1 << 29) != 0;
                let doubles = instruction & (1 << 22) != 0;
                if !wide && (scalar || doubles) {
                    return Err(format!(
                        "Invalid ARM64 SIMD integer conversion {instruction:#010x} at {current_pc:#x}."
                    ));
                }
                let source_vector = vectors[source];
                let mut result = [0_u8; 16];
                if doubles {
                    let width = if scalar { 8 } else { 16 };
                    for (out, input) in result[..width]
                        .as_chunks_mut::<8>()
                        .0
                        .iter_mut()
                        .zip(source_vector.as_chunks::<8>().0)
                    {
                        let bits = u64::from_le_bytes(*input);
                        let value = if unsigned {
                            bits as f64
                        } else {
                            (bits as i64) as f64
                        };
                        *out = value.to_le_bytes();
                    }
                } else {
                    let width = if scalar {
                        4
                    } else if wide {
                        16
                    } else {
                        8
                    };
                    for (out, input) in result[..width]
                        .as_chunks_mut::<4>()
                        .0
                        .iter_mut()
                        .zip(source_vector.as_chunks::<4>().0)
                    {
                        let bits = u32::from_le_bytes(*input);
                        let value = if unsigned {
                            bits as f32
                        } else {
                            (bits as i32) as f32
                        };
                        *out = value.to_le_bytes();
                    }
                }
                vectors[destination] = result;
            }
            // Advanced SIMD integer MOVI, MVNI, ORR, and BIC with modified immediates.
            Opcode::SimdMoveImmediate => {
                let immediate =
                    u64::from(((instruction >> 16) & 7) << 5 | ((instruction >> 5) & 31));
                let mode = (instruction >> 12) & 15;
                let invert = instruction & (1 << 29) != 0;
                let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                let expanded = match mode {
                    0..=7 => (immediate << (mode / 2 * 8)) * 0x0000_0001_0000_0001,
                    8..=11 => (immediate << ((mode - 8) / 2 * 8)) * 0x0001_0001_0001_0001,
                    12 | 13 => {
                        let shift = (mode - 11) * 8;
                        ((immediate << shift) | ((1 << shift) - 1)) * 0x0000_0001_0000_0001
                    }
                    14 if invert => u64::from_le_bytes(std::array::from_fn(|index| {
                        if immediate & (1 << index) != 0 {
                            0xff
                        } else {
                            0
                        }
                    })),
                    _ => u64::from_le_bytes([immediate as u8; 8]),
                };
                let vector = &mut vectors[destination];
                let combine = mode < 12 && mode & 1 != 0;
                for lane in vector[..width].as_chunks_mut::<8>().0 {
                    let previous = u64::from_le_bytes(*lane);
                    let result = match (combine, invert && mode != 14) {
                        (true, true) => previous & !expanded,
                        (true, false) => previous | expanded,
                        (false, true) => !expanded,
                        (false, false) => expanded,
                    };
                    *lane = result.to_le_bytes();
                }
                vector[width..].fill(0);
            }
            // Advanced SIMD floating-point FMOV (modified immediate: 2S, 4S, 2D).
            Opcode::SimdFloatMoveImmediate => {
                let wide = instruction & (1 << 30) != 0;
                let double = instruction & (1 << 29) != 0;
                if double && !wide {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
                let imm8 = (((instruction >> 16) & 7) << 5) | ((instruction >> 5) & 31);
                let sign = (imm8 >> 7) & 1;
                let exp3 = (imm8 >> 4) & 7;
                let frac4 = imm8 & 15;
                let b = (exp3 >> 2) & 1;
                let not_b = b ^ 1;
                let mut out = [0_u8; 16];
                if double {
                    let exp = (not_b << 10) | (if b == 1 { 0x3fc } else { 0 }) | (exp3 & 3);
                    let bits =
                        (u64::from(sign) << 63) | (u64::from(exp) << 52) | (u64::from(frac4) << 48);
                    let bytes = bits.to_le_bytes();
                    out[0..8].copy_from_slice(&bytes);
                    out[8..16].copy_from_slice(&bytes);
                } else {
                    let exp = (not_b << 7) | (if b == 1 { 0x7c } else { 0 }) | (exp3 & 3);
                    let bits = (sign << 31) | (exp << 23) | (frac4 << 19);
                    let bytes = bits.to_le_bytes();
                    let lanes = if wide { 4 } else { 2 };
                    for lane in 0..lanes {
                        out[lane * 4..lane * 4 + 4].copy_from_slice(&bytes);
                    }
                }
                vectors[destination] = out;
            }
            // Vector integer SMAX, SMIN, UMAX, UMIN.
            Opcode::SimdIntegerMinMax => {
                let wide = instruction & (1 << 30) != 0;
                let unsigned = instruction & (1 << 29) != 0;
                let size = (instruction >> 22) & 3;
                let is_min = instruction & (1 << 11) != 0;
                if size == 3 {
                    return Err(format!("Invalid ARM64 SIMD min/max at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << size;
                let total_bytes = if wide { 16 } else { 8 };
                let rm = ((instruction >> 16) & 31) as usize;
                let lhs = vectors[source];
                let rhs = vectors[rm];
                let mut out = [0_u8; 16];
                for off in (0..total_bytes).step_by(lane_bytes) {
                    let a = load_word(&lhs, off, lane_bytes)?;
                    let b = load_word(&rhs, off, lane_bytes)?;
                    let pick_a = if unsigned {
                        if is_min { a < b } else { a > b }
                    } else {
                        let ext = 64 - lane_bytes * 8;
                        let sa = ((a << ext) as i64) >> ext;
                        let sb = ((b << ext) as i64) >> ext;
                        if is_min { sa < sb } else { sa > sb }
                    };
                    let val = if pick_a { a } else { b };
                    out[off..off + lane_bytes].copy_from_slice(&val.to_le_bytes()[..lane_bytes]);
                }
                vectors[destination] = out;
            }
            // Vector integer MUL, MLA, MLS.
            Opcode::SimdIntegerMultiply => {
                let wide = instruction & (1 << 30) != 0;
                let size = (instruction >> 22) & 3;
                if size == 3 {
                    return Err(format!("Invalid ARM64 SIMD multiply at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << size;
                let total_bytes = if wide { 16 } else { 8 };
                let rm = ((instruction >> 16) & 31) as usize;
                let op = instruction & 0xbf20_fc00;
                let lhs = vectors[source];
                let rhs = vectors[rm];
                let acc = vectors[destination];
                let mut out = [0_u8; 16];
                for off in (0..total_bytes).step_by(lane_bytes) {
                    let a = load_word(&lhs, off, lane_bytes)?;
                    let b = load_word(&rhs, off, lane_bytes)?;
                    let d = load_word(&acc, off, lane_bytes)?;
                    let prod = a.wrapping_mul(b);
                    let res = match op {
                        0x0e20_9c00 => prod,
                        0x0e20_9400 => d.wrapping_add(prod),
                        _ => d.wrapping_sub(prod),
                    };
                    out[off..off + lane_bytes].copy_from_slice(&res.to_le_bytes()[..lane_bytes]);
                }
                vectors[destination] = out;
            }
            // Vector integer ABS and NEG.
            Opcode::SimdIntegerAbsNeg => {
                let wide = instruction & (1 << 30) != 0;
                let is_neg = instruction & (1 << 29) != 0;
                let size = (instruction >> 22) & 3;
                if size == 3 && !wide {
                    return Err(format!("Invalid ARM64 SIMD ABS/NEG at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << size;
                let total_bytes = if wide { 16 } else { 8 };
                let src = vectors[source];
                let mut out = [0_u8; 16];
                for off in (0..total_bytes).step_by(lane_bytes) {
                    let raw = load_word(&src, off, lane_bytes)?;
                    let ext = 64 - lane_bytes * 8;
                    let signed = ((raw << ext) as i64) >> ext;
                    let res = if is_neg {
                        signed.wrapping_neg() as u64
                    } else {
                        signed.wrapping_abs() as u64
                    };
                    out[off..off + lane_bytes].copy_from_slice(&res.to_le_bytes()[..lane_bytes]);
                }
                vectors[destination] = out;
            }
            // Vector integer ADD / SUB (.8B/.16B/.4H/.8H/.2S/.4S/.2D).
            Opcode::SimdIntegerAddSub => {
                let q = (instruction >> 30) & 1;
                let sub = instruction & (1 << 29) != 0;
                let size = (instruction >> 22) & 3;
                let rm = ((instruction >> 16) & 31) as usize;
                let lane_bytes = 1_usize << size;
                let total_bytes = if q == 1 { 16 } else { 8 };
                let mut out = [0_u8; 16];
                for off in (0..total_bytes).step_by(lane_bytes) {
                    let a = load_word(&vectors[source], off, lane_bytes)?;
                    let b = load_word(&vectors[rm], off, lane_bytes)?;
                    let res = if sub {
                        a.wrapping_sub(b)
                    } else {
                        a.wrapping_add(b)
                    };
                    out[off..off + lane_bytes].copy_from_slice(&res.to_le_bytes()[..lane_bytes]);
                }
                vectors[destination] = out;
            }
            // Vector NOT/MVN (.8B / .16B) and RBIT (.8B / .16B).
            Opcode::SimdBitwiseNotReverse => {
                let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                let rbit = instruction & (1 << 22) != 0;
                let input = vectors[source];
                let mut out = [0_u8; 16];
                for (o, i) in out[..width].iter_mut().zip(input.iter()) {
                    *o = if rbit { i.reverse_bits() } else { !i };
                }
                vectors[destination] = out;
            }
            // Vector CNT (.8B / .16B).
            Opcode::SimdCountBits => {
                let lanes = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                let mut out = [0_u8; 16];
                for i in 0..lanes {
                    out[i] = vectors[source][i].count_ones() as u8;
                }
                vectors[destination] = out;
            }
            // Vector across-lanes sum: UADDLV, SADDLV, ADDV.
            Opcode::SimdReduceSum => {
                let is_addv = instruction & 0x10000 != 0;
                let unsigned = instruction & (1 << 29) != 0;
                let q = (instruction >> 30) & 1;
                let size = (instruction >> 22) & 3;
                let lane_bytes = 1_usize << size;
                let total_bytes = if q == 1 { 16 } else { 8 };
                let mut u_sum = 0_u64;
                let mut s_sum = 0_i64;
                for off in (0..total_bytes).step_by(lane_bytes) {
                    let raw = load_word(&vectors[source], off, lane_bytes)?;
                    u_sum = u_sum.wrapping_add(raw);
                    let signed_val = match lane_bytes {
                        1 => i64::from(raw as u8 as i8),
                        2 => i64::from(raw as u16 as i16),
                        4 => i64::from(raw as u32 as i32),
                        _ => raw as i64,
                    };
                    s_sum = s_sum.wrapping_add(signed_val);
                }
                let out_bytes = if is_addv {
                    lane_bytes
                } else {
                    (lane_bytes * 2).min(8)
                };
                let result = if !is_addv && !unsigned {
                    s_sum as u64
                } else {
                    u_sum
                };
                vectors[destination] = [0; 16];
                vectors[destination][..out_bytes]
                    .copy_from_slice(&result.to_le_bytes()[..out_bytes]);
            }
            // Vector integer comparisons against zero: CMGT, CMGE, CMEQ, CMLE, CMLT (#0).
            Opcode::SimdCompareZero => {
                let size = (instruction >> 22) & 3;
                let lane_bytes = 1_usize << size;
                let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                if size == 3 && width == 8 {
                    return Err(format!("Invalid ARM64 SIMD comparison at {current_pc:#x}."));
                }
                let kind = instruction & 0xbf3f_fc00;
                let input = vectors[source];
                let mut result = [0; 16];
                for offset in (0..width).step_by(lane_bytes) {
                    let raw = load_word(&input, offset, lane_bytes)?;
                    let signed = match lane_bytes {
                        1 => i64::from(raw as u8 as i8),
                        2 => i64::from(raw as u16 as i16),
                        4 => i64::from(raw as u32 as i32),
                        _ => raw as i64,
                    };
                    let matched = match kind {
                        0x0e20_8800 => signed > 0,  // CMGT #0
                        0x2e20_8800 => signed >= 0, // CMGE #0
                        0x0e20_9800 => signed == 0, // CMEQ #0
                        0x2e20_9800 => signed <= 0, // CMLE #0
                        _ => signed < 0,            // CMLT #0
                    };
                    if matched {
                        result[offset..offset + lane_bytes].fill(0xff);
                    }
                }
                vectors[destination] = result;
            }
            // Vector integer register comparisons: CMGT, CMGE, CMHI, CMHS.
            Opcode::SimdCompareRegister => {
                let q = (instruction >> 30) & 1;
                let unsigned = instruction & (1 << 29) != 0;
                let size = (instruction >> 22) & 3;
                let rm = ((instruction >> 16) & 31) as usize;
                let or_equal = instruction & (1 << 11) != 0;
                let lane_bytes = 1_usize << size;
                let total_bytes = if q == 1 { 16 } else { 8 };
                if size == 3 && q == 0 {
                    return Err(format!("Invalid ARM64 SIMD comparison at {current_pc:#x}."));
                }
                let lhs_vec = vectors[source];
                let rhs_vec = vectors[rm];
                let mut out = [0_u8; 16];
                for off in (0..total_bytes).step_by(lane_bytes) {
                    let a = load_word(&lhs_vec, off, lane_bytes)?;
                    let b = load_word(&rhs_vec, off, lane_bytes)?;
                    let matched = if unsigned {
                        if or_equal { a >= b } else { a > b }
                    } else {
                        let sa = match lane_bytes {
                            1 => i64::from(a as u8 as i8),
                            2 => i64::from(a as u16 as i16),
                            4 => i64::from(a as u32 as i32),
                            _ => a as i64,
                        };
                        let sb = match lane_bytes {
                            1 => i64::from(b as u8 as i8),
                            2 => i64::from(b as u16 as i16),
                            4 => i64::from(b as u32 as i32),
                            _ => b as i64,
                        };
                        if or_equal { sa >= sb } else { sa > sb }
                    };
                    if matched {
                        out[off..off + lane_bytes].fill(0xff);
                    }
                }
                vectors[destination] = out;
            }
            // Vector CMTST and CMEQ (8B/16B, 4H/8H, 2S/4S, 2D).
            Opcode::SimdTestBitsOrEqual => {
                let q = (instruction >> 30) & 1;
                let size = (instruction >> 22) & 3;
                let equals = instruction & (1 << 29) != 0;
                if q == 0 && size == 3 {
                    return Err(format!("Invalid ARM64 SIMD comparison at {current_pc:#x}."));
                }
                let rm = ((instruction >> 16) & 31) as usize;
                let lane_bytes = 1_usize << size;
                let total_bytes = if q == 1 { 16 } else { 8 };
                let mut out = [0_u8; 16];
                for off in (0..total_bytes).step_by(lane_bytes) {
                    let left = &vectors[source][off..off + lane_bytes];
                    let right = &vectors[rm][off..off + lane_bytes];
                    let matches = if equals {
                        left == right
                    } else {
                        left.iter().zip(right).any(|(a, b)| a & b != 0)
                    };
                    if matches {
                        out[off..off + lane_bytes].fill(0xff);
                    }
                }
                vectors[destination] = out;
            }
            // Vector bitwise logical (AND/BIC/ORR/ORN/EOR/BSL/BIT/BIF .8B/.16B, includes MOV Vd.16B, Vn.16B).
            Opcode::SimdLogical => {
                let q = (instruction >> 30) & 1;
                let u = (instruction >> 29) & 1;
                let size = (instruction >> 22) & 3;
                let rm = ((instruction >> 16) & 31) as usize;
                let total_bytes = if q == 1 { 16 } else { 8 };
                let a = vectors[source];
                let b = vectors[rm];
                let d = vectors[destination];
                let mut out = [0_u8; 16];
                for i in 0..total_bytes {
                    out[i] = match (u, size) {
                        (0, 0) => a[i] & b[i],                    // AND
                        (0, 1) => a[i] & !b[i],                   // BIC
                        (0, 2) => a[i] | b[i],                    // ORR / MOV
                        (0, 3) => a[i] | !b[i],                   // ORN
                        (1, 0) => a[i] ^ b[i],                    // EOR
                        (1, 1) => (d[i] & a[i]) | (!d[i] & b[i]), // BSL
                        (1, 2) => (b[i] & a[i]) | (!b[i] & d[i]), // BIT
                        _ => (!b[i] & a[i]) | (b[i] & d[i]),      // BIF
                    };
                }
                vectors[destination] = out;
            }
            // UMOV / SMOV (extract vector element to general-purpose register).
            Opcode::SimdMoveToGeneral => {
                let signed = instruction & 0x1000 == 0;
                let q = (instruction >> 30) & 1;
                let imm5 = (instruction >> 16) & 0x1f;
                let tz = imm5.trailing_zeros();
                if tz > 3 {
                    return Err(format!("Invalid ARM64 UMOV/SMOV at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << tz;
                let index = (imm5 >> (tz + 1)) as usize;
                let offset = index * lane_bytes;
                if offset + lane_bytes > 16 {
                    return Err(format!(
                        "ARM64 UMOV/SMOV lane out of bounds at {current_pc:#x}."
                    ));
                }
                let raw = load_word(&vectors[source], offset, lane_bytes)?;
                if destination != 31 {
                    registers[destination] = if !signed {
                        raw
                    } else if q == 1 {
                        match lane_bytes {
                            1 => (raw as u8 as i8 as i64) as u64,
                            2 => (raw as u16 as i16 as i64) as u64,
                            4 => (raw as u32 as i32 as i64) as u64,
                            _ => raw,
                        }
                    } else {
                        match lane_bytes {
                            1 => u64::from(raw as u8 as i8 as i32 as u32),
                            2 => u64::from(raw as u16 as i16 as i32 as u32),
                            _ => u64::from(raw as u32),
                        }
                    };
                }
            }
            // DUP (scalar) copies a selected source vector element into the low scalar lane.
            Opcode::SimdDuplicateScalar => {
                let selector = (instruction >> 16) & 31;
                let size = selector.trailing_zeros();
                if size > 3 {
                    return Err(format!("Invalid ARM64 scalar DUP at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << size;
                let offset = (selector >> (size + 1)) as usize * lane_bytes;
                if offset + lane_bytes > 16 {
                    return Err(format!("ARM64 scalar DUP lane out of bounds at {current_pc:#x}."));
                }
                let input = vectors[source];
                let mut result = [0; 16];
                result[..lane_bytes].copy_from_slice(&input[offset..offset + lane_bytes]);
                vectors[destination] = result;
            }
            // INS (element) copies one lane from source vector into a lane of destination vector.
            Opcode::SimdInsertElement => {
                let imm5 = (instruction >> 16) & 31;
                let imm4 = (instruction >> 11) & 15;
                let size = imm5.trailing_zeros();
                if size > 3 {
                    return Err(format!("Invalid ARM64 element INS at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << size;
                let dst_off = (imm5 >> (size + 1)) as usize * lane_bytes;
                let src_off = (imm4 >> size) as usize * lane_bytes;
                if dst_off + lane_bytes > 16 || src_off + lane_bytes > 16 {
                    return Err(format!("ARM64 element INS lane out of bounds at {current_pc:#x}."));
                }
                let input = vectors[source];
                vectors[destination][dst_off..dst_off + lane_bytes]
                    .copy_from_slice(&input[src_off..src_off + lane_bytes]);
            }
            // DUP broadcasts a selected source vector element.
            Opcode::SimdDuplicateElement => {
                let selector = (instruction >> 16) & 31;
                let size = selector.trailing_zeros();
                let width = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                if size > 3 || (size == 3 && width == 8) {
                    return Err(format!("Invalid ARM64 vector DUP at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << size;
                let offset = (selector >> (size + 1)) as usize * lane_bytes;
                let input = vectors[source];
                let mut result = [0; 16];
                for lane in result[..width].chunks_exact_mut(lane_bytes) {
                    lane.copy_from_slice(&input[offset..offset + lane_bytes]);
                }
                vectors[destination] = result;
            }
            // DUP (general -> vector) and INS (general -> vector element).
            Opcode::SimdMoveFromGeneral => {
                let is_ins = instruction & 0x1000 != 0;
                let imm5 = (instruction >> 16) & 0x1f;
                let tz = imm5.trailing_zeros();
                if tz > 3 {
                    return Err(format!("Invalid ARM64 DUP/INS at {current_pc:#x}."));
                }
                let lane_bytes = 1_usize << tz;
                let val = if source == 31 { 0 } else { registers[source] };
                let src_bytes = val.to_le_bytes();
                if is_ins {
                    let index = (imm5 >> (tz + 1)) as usize;
                    let offset = index * lane_bytes;
                    if offset + lane_bytes > 16 {
                        return Err(format!("ARM64 INS lane out of bounds at {current_pc:#x}."));
                    }
                    vectors[destination][offset..offset + lane_bytes]
                        .copy_from_slice(&src_bytes[..lane_bytes]);
                } else {
                    let total_bytes = if instruction & (1 << 30) != 0 { 16 } else { 8 };
                    vectors[destination] = [0; 16];
                    for off in (0..total_bytes).step_by(lane_bytes) {
                        vectors[destination][off..off + lane_bytes]
                            .copy_from_slice(&src_bytes[..lane_bytes]);
                    }
                }
            }
            // Advanced SIMD load/store multiple structures: LD1..LD4, ST1..ST4 (no-offset and post-index).
            Opcode::SimdLoadStoreMultiple => {
                let wide = instruction & (1 << 30) != 0;
                let post_index = instruction & (1 << 23) != 0;
                let load = instruction & (1 << 22) != 0;
                let opcode = (instruction >> 12) & 0xf;
                let size = (instruction >> 10) & 3;
                let (rpt, selem) = match opcode {
                    0x0 => (1, 4), // LD4/ST4
                    0x2 => (4, 1), // LD1/ST1 (4 regs)
                    0x4 => (1, 3), // LD3/ST3
                    0x6 => (3, 1), // LD1/ST1 (3 regs)
                    0x7 => (1, 1), // LD1/ST1 (1 reg)
                    0x8 => (1, 2), // LD2/ST2
                    0xa => (2, 1), // LD1/ST1 (2 regs)
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                };
                if size == 3 && !wide && selem != 1 {
                    return Err(format!(
                        "Invalid ARM64 SIMD structure access at {current_pc:#x}."
                    ));
                }
                let ebytes = 1_usize << size;
                let reg_bytes = if wide { 16 } else { 8 };
                let elements = reg_bytes / ebytes;
                let base = if source == 31 { sp } else { registers[source] };
                let total_bytes = (rpt * selem * reg_bytes) as u64;
                if pointer_import_bloom.may_overlap(
                    base.saturating_sub(7),
                    base.saturating_add(total_bytes.saturating_sub(1)),
                ) && pointer_imports
                    .range(
                        base.saturating_sub(7)..=base.saturating_add(total_bytes.saturating_sub(1)),
                    )
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest SIMD structure access intersects an iOS pointer import at {base:#x}."
                    ));
                }
                let mut addr = base;
                let mut tt = destination;
                for _ in 0..rpt {
                    if load {
                        for s in 0..selem {
                            vectors[(tt + s) & 31] = [0; 16];
                        }
                    }
                    for e in 0..elements {
                        let lane_off = e * ebytes;
                        for s in 0..selem {
                            let reg = (tt + s) & 31;
                            if load {
                                let bytes = fast_read_bytes(
                                    addr,
                                    ebytes,
                                    current_tid,
                                    &mut last_data_read,
                                    &text,
                                    &threads,
                                    &heap,
                                    &data,
                                )
                                .ok_or_else(|| {
                                    format!(
                                        "Guest SIMD structure read outside mapped memory at {addr:#x}."
                                    )
                                })?;
                                vectors[reg][lane_off..lane_off + ebytes].copy_from_slice(bytes);
                            } else {
                                let slot = fast_writable_slice(
                                    addr,
                                    ebytes,
                                    current_tid,
                                    &mut last_data_write,
                                    &mut threads,
                                    &mut heap,
                                    &mut data,
                                )
                                .ok_or_else(|| {
                                    format!(
                                        "Guest SIMD structure write outside writable memory at {addr:#x}."
                                    )
                                })?;
                                slot.copy_from_slice(&vectors[reg][lane_off..lane_off + ebytes]);
                            }
                            addr = addr.wrapping_add(ebytes as u64);
                        }
                    }
                    tt = (tt + selem) & 31;
                }
                if post_index {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let updated = if rm == 31 {
                        addr
                    } else {
                        base.wrapping_add(registers[rm])
                    };
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // Advanced SIMD load single structure and replicate to all lanes: LD1R..LD4R.
            Opcode::SimdLoadReplicate => {
                let wide = instruction & (1 << 30) != 0;
                let post_index = instruction & (1 << 23) != 0;
                let r_bit = (instruction >> 21) & 1;
                let opcode_low = (instruction >> 13) & 1;
                let selem = ((opcode_low << 1) | r_bit) as usize + 1;
                let size = (instruction >> 10) & 3;
                let ebytes = 1_usize << size;
                let reg_bytes = if wide { 16 } else { 8 };
                let elements = reg_bytes / ebytes;
                let base = if source == 31 { sp } else { registers[source] };
                let mut addr = base;
                for s in 0..selem {
                    let bytes = fast_read_bytes(
                        addr,
                        ebytes,
                        current_tid,
                        &mut last_data_read,
                        &text,
                        &threads,
                        &heap,
                        &data,
                    )
                    .ok_or_else(|| {
                        format!("Guest SIMD replicate read outside mapped memory at {addr:#x}.")
                    })?
                    .to_vec();
                    let reg = (destination + s) & 31;
                    vectors[reg] = [0; 16];
                    for e in 0..elements {
                        vectors[reg][e * ebytes..(e + 1) * ebytes].copy_from_slice(&bytes);
                    }
                    addr = addr.wrapping_add(ebytes as u64);
                }
                if post_index {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let updated = if rm == 31 {
                        addr
                    } else {
                        base.wrapping_add(registers[rm])
                    };
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // Advanced SIMD load/store single structure to/from one lane: LD1..LD4, ST1..ST4.
            Opcode::SimdLoadStoreLane => {
                let q = (instruction >> 30) & 1;
                let post_index = instruction & (1 << 23) != 0;
                let load = instruction & (1 << 22) != 0;
                let r_bit = (instruction >> 21) & 1;
                let opcode = (instruction >> 13) & 7;
                let s_bit = (instruction >> 12) & 1;
                let size = (instruction >> 10) & 3;
                let selem = (((opcode & 1) << 1) | r_bit) as usize + 1;
                let (ebytes, index) = match opcode >> 1 {
                    0 => (1_usize, ((q << 3) | (s_bit << 2) | size) as usize),
                    1 if size & 1 == 0 => {
                        (2_usize, ((q << 2) | (s_bit << 1) | (size >> 1)) as usize)
                    }
                    2 if size == 0 => (4_usize, ((q << 1) | s_bit) as usize),
                    2 if size == 1 && s_bit == 0 => (8_usize, q as usize),
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                };
                let lane_off = index * ebytes;
                let base = if source == 31 { sp } else { registers[source] };
                let mut addr = base;
                for s in 0..selem {
                    let reg = (destination + s) & 31;
                    if load {
                        let bytes = fast_read_bytes(
                            addr,
                            ebytes,
                            current_tid,
                            &mut last_data_read,
                            &text,
                            &threads,
                            &heap,
                            &data,
                        )
                        .ok_or_else(|| {
                            format!(
                                "Guest SIMD single-lane read outside mapped memory at {addr:#x}."
                            )
                        })?
                        .to_vec();
                        vectors[reg][lane_off..lane_off + ebytes].copy_from_slice(&bytes);
                    } else {
                        let slot = fast_writable_slice(
                            addr,
                            ebytes,
                            current_tid,
                            &mut last_data_write,
                            &mut threads,
                            &mut heap,
                            &mut data,
                        )
                        .ok_or_else(|| {
                            format!(
                                "Guest SIMD single-lane write outside writable memory at {addr:#x}."
                            )
                        })?;
                        slot.copy_from_slice(&vectors[reg][lane_off..lane_off + ebytes]);
                    }
                    addr = addr.wrapping_add(ebytes as u64);
                }
                if post_index {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let updated = if rm == 31 {
                        addr
                    } else {
                        base.wrapping_add(registers[rm])
                    };
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // SIMD/FP single-register loads and stores (B/H/S/D/Q) with scaled, unscaled, pre/post, or reg offset.
            Opcode::SimdLoadStore => {
                let size = (instruction >> 30) & 3;
                let opc_hi = (instruction >> 23) & 1;
                let width: usize = match (size, opc_hi) {
                    (0, 0) => 1,
                    (1, 0) => 2,
                    (2, 0) => 4,
                    (3, 0) => 8,
                    (0, 1) => 16,
                    _ => {
                        return Err(format!(
                            "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                        ));
                    }
                };
                let base = if source == 31 { sp } else { registers[source] };
                if source == 31 && !base.is_multiple_of(16) {
                    return Err(format!("Unaligned guest stack pointer {base:#x}."));
                }
                let reg_off = instruction & (1 << 24) == 0 && instruction & (1 << 21) != 0;
                let (displacement, mode) = if reg_off {
                    let rm = ((instruction >> 16) & 31) as usize;
                    let option = (instruction >> 13) & 7;
                    let scale = if instruction & (1 << 12) != 0 {
                        width.trailing_zeros()
                    } else {
                        0
                    };
                    let idx = extend_register(if rm == 31 { 0 } else { registers[rm] }, option);
                    ((idx << scale) as i64, 0_u32)
                } else if instruction & (1 << 24) != 0 {
                    (i64::from((instruction >> 10) & 0xfff) * width as i64, 0)
                } else {
                    let immediate = ((instruction >> 12) & 0x1ff) as i16;
                    (i64::from(immediate << 7 >> 7), (instruction >> 10) & 3)
                };
                let updated = base.wrapping_add_signed(displacement);
                let address = if mode == 1 { base } else { updated };
                if pointer_import_bloom.may_overlap(
                    address.saturating_sub(7),
                    address.saturating_add(width as u64 - 1),
                ) && pointer_imports
                    .range(address.saturating_sub(7)..=address.saturating_add(width as u64 - 1))
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest SIMD access intersects an iOS pointer import at {address:#x}."
                    ));
                }
                if instruction & (1 << 22) != 0 {
                    let bytes = fast_read_bytes(
                        address,
                        width,
                        current_tid,
                        &mut last_data_read,
                        &text,
                        &threads,
                        &heap,
                        &data,
                    )
                    .ok_or_else(|| {
                        format!("Guest SIMD read outside mapped memory at {address:#x}.")
                    })?;
                    vectors[destination] = [0; 16];
                    vectors[destination][..width].copy_from_slice(bytes);
                } else {
                    fast_writable_slice(
                        address,
                        width,
                        current_tid,
                        &mut last_data_write,
                        &mut threads,
                        &mut heap,
                        &mut data,
                    )
                    .ok_or_else(|| {
                        format!("Guest SIMD write outside writable memory at {address:#x}.")
                    })?
                    .copy_from_slice(&vectors[destination][..width]);
                }
                if mode & 1 != 0 {
                    if source == 31 {
                        sp = updated;
                    } else {
                        registers[source] = updated;
                    }
                }
            }
            // ARMv8.1 LSE atomics: LDADD, LDCLR, LDEOR, LDSET, LDSMAX, LDSMIN, LDUMAX, LDUMIN, SWP (B/H/W/X).
            Opcode::AtomicMemory => {
                let width = 1_usize << ((instruction >> 30) & 3);
                let address = if source == 31 { sp } else { registers[source] };
                if !address.is_multiple_of(width as u64) {
                    return Err(format!("Unaligned ARM64 atomic access at {address:#x}."));
                }
                if pointer_imports
                    .range(address.saturating_sub(7)..=address.saturating_add(width as u64 - 1))
                    .next()
                    .is_some()
                {
                    return Err(format!(
                        "Guest atomic access intersects an iOS pointer import at {address:#x}."
                    ));
                }
                let cell = writable_slice(address, width, &mut threads, &mut heap, &mut data)
                    .ok_or_else(|| {
                        format!("Guest atomic access outside writable memory at {address:#x}.")
                    })?;
                let previous = load_word(cell, 0, width)?;
                let rs = ((instruction >> 16) & 31) as usize;
                let operand = if rs == 31 { 0 } else { registers[rs] };
                let is_swp = instruction & (1 << 15) != 0;
                let updated = if is_swp {
                    operand
                } else {
                    match (instruction >> 12) & 7 {
                        0 => previous.wrapping_add(operand),
                        1 => previous & !operand,
                        2 => previous ^ operand,
                        3 => previous | operand,
                        4 => {
                            if width == 8 {
                                (previous as i64).max(operand as i64) as u64
                            } else {
                                (previous as i32).max(operand as i32) as u64
                            }
                        }
                        5 => {
                            if width == 8 {
                                (previous as i64).min(operand as i64) as u64
                            } else {
                                (previous as i32).min(operand as i32) as u64
                            }
                        }
                        6 => previous.max(operand),
                        _ => previous.min(operand),
                    }
                };
                cell.copy_from_slice(&updated.to_le_bytes()[..width]);
                if destination != 31 {
                    registers[destination] = previous;
                }
            }
            Opcode::NeonFallback => {
                if !crate::simulator_neon::execute(instruction, &mut vectors, &mut registers) {
                    return Err(format!(
                        "Unsupported ARM64 opcode {instruction:#010x} at guest address {current_pc:#x}."
                    ));
                }
            }
        }
    }
    let state = threads
        .iter()
        .enumerate()
        .map(|(id, thread)| {
            let address = if id == current_tid { pc } else { thread.pc };
            format!(
                "{} {:?} at {address:#x} ({} steps)",
                thread.name, thread.state, thread.executed_steps
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    Err(format!(
        "Simulator instruction budget exhausted after {step_limit} steps. Guest threads: {state}."
    ))
}

fn decode_bitmask(n: u32, imms: u32, immr: u32, wide: bool) -> Option<u64> {
    if !wide && n != 0 {
        return None;
    }
    let combined = (n << 6) | (!imms & 0x3f);
    if combined == 0 {
        return None;
    }
    let len = 31 - combined.leading_zeros();
    if len < 1 {
        return None;
    }
    let levels = (1_u32 << len) - 1;
    let s = imms & levels;
    if s == levels {
        return None;
    }
    let r = immr & levels;
    let esize = 1_u32 << len;
    let welem = (1_u64 << (s + 1)) - 1;
    let elem_mask = if esize == 64 {
        u64::MAX
    } else {
        (1_u64 << esize) - 1
    };
    let rotated = if r == 0 {
        welem
    } else {
        ((welem >> r) | (welem << (esize - r))) & elem_mask
    };
    let mut pattern = 0_u64;
    let mut shift = 0;
    while shift < 64 {
        pattern |= rotated << shift;
        shift += esize;
    }
    Some(if wide {
        pattern
    } else {
        u64::from(pattern as u32)
    })
}

fn extend_register(value: u64, option: u32) -> u64 {
    match option {
        0 => u64::from(value as u8),
        1 => u64::from(value as u16),
        2 => u64::from(value as u32),
        3 => value,
        4 => (value as i8 as i64) as u64,
        5 => (value as i16 as i64) as u64,
        6 => (value as i32 as i64) as u64,
        _ => value,
    }
}

fn load_word(bytes: &[u8], offset: usize, width: usize) -> Result<u64, String> {
    match width {
        1 => Ok(u64::from(
            *bytes.get(offset).ok_or("Byte read out of bounds.")?,
        )),
        2 => {
            let mut word = [0; 2];
            word.copy_from_slice(range(bytes, offset, 2)?);
            Ok(u64::from(u16::from_le_bytes(word)))
        }
        4 => u32_at(bytes, offset).map(u64::from),
        8 => u64_at(bytes, offset),
        _ => Err(format!("Unsupported load width {width}.")),
    }
}

fn guest_bytes_at<'a>(
    address: u64,
    regions: impl Iterator<Item = (u64, &'a [u8])>,
) -> Option<&'a [u8]> {
    regions
        .filter_map(|(base, bytes)| {
            let offset = guest_offset(address, base, bytes.len(), 1)?;
            Some(&bytes[offset..])
        })
        .next()
}

fn read_guest_string<'a>(
    address: u64,
    regions: impl Iterator<Item = (u64, &'a [u8])>,
) -> Result<&'a [u8], String> {
    let bytes = guest_bytes_at(address, regions)
        .ok_or_else(|| format!("Invalid guest string pointer {address:#x}."))?;
    let end = bytes
        .iter()
        .take(1_048_576)
        .position(|byte| *byte == 0)
        .ok_or_else(|| format!("Unterminated guest string at {address:#x}."))?;
    Ok(&bytes[..end])
}

fn guest_offset(address: u64, base: u64, length: usize, width: usize) -> Option<usize> {
    let offset = usize::try_from(address.checked_sub(base)?).ok()?;
    (offset.checked_add(width)? <= length).then_some(offset)
}

fn range(bytes: &[u8], start: usize, length: usize) -> Result<&[u8], String> {
    bytes
        .get(start..start.saturating_add(length))
        .ok_or_else(|| {
            format!("Binary range at {start:#x} with length {length:#x} is out of bounds.")
        })
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    let mut word = [0; 4];
    word.copy_from_slice(range(bytes, offset, 4)?);
    Ok(u32::from_le_bytes(word))
}

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, String> {
    let mut word = [0; 8];
    word.copy_from_slice(range(bytes, offset, 8)?);
    Ok(u64::from_le_bytes(word))
}

fn usize_at(bytes: &[u8], offset: usize) -> Result<usize, String> {
    usize::try_from(u64_at(bytes, offset)?).map_err(|_| "Mach-O offset is too large.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(platform: u32, instructions: &[u32]) -> Vec<u8> {
        const ENTRY: u32 = 32 + 72 + 24 + 24;
        let mut words = vec![0xfeed_facf, CPU_TYPE_ARM64, 0, 2, 3, ENTRY - 32, 0, 0];
        words.extend([LC_SEGMENT_64, 72, 0x4554_5f5f, 0x5458, 0, 0]);
        let file_size = ENTRY + instructions.len() as u32 * 4;
        words.extend([0, 1, 4096, 0, 0, 0, file_size, 0, 5, 5, 0, 0]);
        words.extend([LC_BUILD_VERSION, 24, platform, 0, 0, 0]);
        words.extend([LC_MAIN, 24, ENTRY, 0, 0, 0]);
        words.extend_from_slice(instructions);
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    #[test]
    fn loads_and_runs_simulator_entry_point() {
        let image = fixture(PLATFORM_IOS_SIMULATOR, &[0x5280_0540, 0xd65f_03c0]);
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn cancels_preview_when_a_single_guest_thread_keeps_running() {
        let fixture = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x9400_0002, // bl to host import
                0x1400_0000, // b to self
                0xd65f_03c0, // import stub
            ],
        );
        let mut image = load_executable(&fixture).unwrap();
        image.imports.insert(image.entry + 8, "_cancel_preview");
        let cancelled = AtomicBool::new(false);
        let mut io = InteractiveIo {
            commands: None,
            cancelled: Some(&cancelled),
            device_profile: DeviceProfile::default(),
            on_frame: Box::new(|_, _| false),
            pending_taps: VecDeque::new(),
            pending_text: VecDeque::new(),
        };
        assert_eq!(
            execute_with_io(
                &image,
                [0, 0],
                |name, _| {
                    assert_eq!(name, "_cancel_preview");
                    cancelled.store(true, Ordering::Relaxed);
                    Ok(0)
                },
                None,
                8192,
                Some(&mut io),
            )
            .unwrap(),
            0
        );
    }

    #[test]
    fn saves_link_register_and_passes_data_through_stack() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_43ff, // sub sp, sp, #16
                0xf900_07fe, // str x30, [sp, #8]
                0xd280_0500, // mov x0, #40
                0xf900_03e0, // str x0, [sp]
                0x9400_0004, // bl increment
                0xf940_07fe, // ldr x30, [sp, #8]
                0x9100_43ff, // add sp, sp, #16
                0xd65f_03c0, // ret
                0xf940_03e0, // increment: ldr x0, [sp]
                0x9100_0800, // add x0, x0, #2
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn loads_the_stack_guard_and_calls_a_function_through_pointer_imports() {
        let code: Vec<_> = [
            0xa9bf_7be0_u32, // stp x0, x30, [sp, #-16]!
            0xb000_0008,     // adrp x8, 0x1000
            0xf940_0109,     // ldr x9, [x8]
            0xf940_0120,     // ldr x0, [x9]
            0xf800_03e0,     // stur x0, [sp]
            0xf840_03e0,     // ldur x0, [sp]
            0xf940_0508,     // ldr x8, [x8, #8]
            0xd63f_0100,     // blr x8
            0xf940_07fe,     // ldr x30, [sp, #8]
            0x9100_43ff,     // add sp, sp, #16
            0xd65f_03c0,     // ret
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let mut image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::new(),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::from([(0x1000, "___stack_chk_guard"), (0x1008, "_abs")]),
        };
        let expected = call_import("_abs", STACK_GUARD_VALUE).unwrap();
        assert_eq!(
            execute_entry(&image, [0, 0], call_import).unwrap(),
            expected
        );
        image.pointer_imports.insert(0x1008, "_unavailable");
        assert_eq!(
            execute_entry(&image, [0, 0], call_import).unwrap_err(),
            "Unresolved iOS pointer import _unavailable at 0x1008."
        );
    }

    #[test]
    fn loads_a_data_export_from_the_bound_bundle_library() {
        let directory = tempfile::tempdir().unwrap();
        let library_path = directory.path().join("Helper.dylib");
        let mut library = fixture(PLATFORM_IOS_SIMULATOR, &[42, 0]);
        // Export _v at image offset 152, the start of the fixture payload.
        let exports = [0, 1, b'_', b'v', 0, 6, 3, 0, 0x98, 1, 0];
        let exports_offset = library.len() as u32;
        library[12..16].copy_from_slice(&MH_DYLIB.to_le_bytes());
        library[128..132].copy_from_slice(&LC_DYLD_EXPORTS_TRIE.to_le_bytes());
        library[136..140].copy_from_slice(&exports_offset.to_le_bytes());
        library[140..144].copy_from_slice(&(exports.len() as u32).to_le_bytes());
        library.extend(exports);
        fs::write(&library_path, library).unwrap();

        let code: Vec<_> = [
            0xb000_0008_u32, // adrp x8, 0x1000
            0xf940_0108, // ldr x8, [x8]
            0xf940_0100, // ldr x0, [x8]
            0xd65f_03c0, // ret
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::new(),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: vec!["@executable_path"],
            dependencies: vec!["@rpath/Helper.dylib"],
            binding_ordinals: BTreeMap::from([(0x1000, 0)]),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::from([(0x1000, "_v")]),
        };
        let runner = directory.path().join("Runner");
        fs::write(&runner, []).unwrap();
        assert_eq!(
            execute_with_limit(&image, [0, 0], call_import, Some(&runner), TEST_MAX_STEPS)
                .unwrap(),
            42
        );
    }

    #[test]
    fn atomic_add_returns_previous_word_and_updates_memory() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_43ff, // sub sp, sp, #16
                0x5280_00a1, // mov w1, #5
                0xb900_03e1, // str w1, [sp]
                0x5280_04a2, // mov w2, #37
                0xb8e2_03e0, // ldaddal w2, w0, [sp]
                0xb940_03e3, // ldr w3, [sp]
                0x8b03_0000, // add x0, x0, x3
                0x9100_43ff, // add sp, sp, #16
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 47);
    }

    #[test]
    fn acquire_byte_load_zero_extends_and_signed_byte_load_sign_extends() {
        let mut code: Vec<_> = [
            0x1000_0068_u32, // adr x8, data at byte 12
            0x38bf_c100,     // ldaprb w0, [x8]
            0xd65f_03c0,     // ret
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        code.extend_from_slice(&[0x80, 0, 0, 0]);
        let run = |code: &[u8]| {
            execute(Executable {
                text: code,
                text_base: 0,
                entry: 0,
                imports: BTreeMap::new(),
                data: Vec::new(),
                pointer_imports: BTreeMap::new(),
                exports: &[],
                rebases: Vec::new(),
                rpaths: Vec::new(),
                dependencies: Vec::new(),
                binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            })
        };
        assert_eq!(run(&code).unwrap(), 0x80);
        code[4..8].copy_from_slice(&0x3880_0100_u32.to_le_bytes()); // ldursb x0, [x8]
        assert_eq!(run(&code).unwrap(), (-128_i64) as u64);
    }

    #[test]
    fn neon_variable_right_shift_uses_lane_signedness() {
        for (shift, expected) in [
            (0x6ea3_4487, 0x4000_0000_4000_0000),
            (0x4ea3_4487, 0xc000_0000_c000_0000),
        ] {
            let image = fixture(
                PLATFORM_IOS_SIMULATOR,
                &[
                    0x4f04_6404, // movi v4.4s, #0x80, lsl #24
                    0x4f07_07e3, // movi v3.4s, #0xff
                    shift,
                    0x9e66_00e0, // fmov x0, d7
                    0xd65f_03c0, // ret
                ],
            );
            assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), expected);
        }
    }

    #[test]
    fn neon_dup_broadcasts_the_selected_source_element() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x4f05_e540, // movi v0.16b, #0xaa
                0x4f02_e6a1, // movi v1.16b, #0x55
                0x6e016000,  // ext v0.16b, v0.16b, v1.16b, #12
                0x4e18_0400, // dup v0.2d, v0.d[1]
                0x9e66_0000, // fmov x0, d0
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(
            execute(load_executable(&image).unwrap()).unwrap(),
            0x5555_5555_5555_5555
        );
    }

    #[test]
    fn neon_rev64_reverses_word_order_within_a_doubleword() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x4f05_e540, // movi v0.16b, #0xaa
                0x4f02_e6a1, // movi v1.16b, #0x55
                0x6e01_6000, // ext v0.16b, v0.16b, v1.16b, #12
                0x0ea0_0800, // rev64 v0.2s, v0.2s
                0x9e66_0000, // fmov x0, d0
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(
            execute(load_executable(&image).unwrap()).unwrap(),
            0xaaaa_aaaa_5555_5555
        );
    }

    #[test]
    fn neon_ext_extracts_across_both_sources_with_an_aliased_destination() {
        for extract in [0x6e01_6000, 0x2e01_2000] {
            let image = fixture(
                PLATFORM_IOS_SIMULATOR,
                &[
                    0x4f05_e540, // movi v0.16b, #0xaa
                    0x4f02_e6a1, // movi v1.16b, #0x55
                    extract,
                    0x9e66_0000, // fmov x0, d0
                    0xd65f_03c0, // ret
                ],
            );
            assert_eq!(
                execute(load_executable(&image).unwrap()).unwrap(),
                0x5555_5555_aaaa_aaaa
            );
        }
    }

    #[test]
    fn neon_addp_wraps_when_combining_two_doubleword_lanes() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x6f07_e7e0, // movi v0.2d, #0xffffffffffffffff
                0x5ef1_b800, // addp d0, v0.2d
                0x9e66_0000, // fmov x0, d0
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(
            execute(load_executable(&image).unwrap()).unwrap(),
            u64::MAX - 1
        );
    }

    #[test]
    fn neon_signed_inclusive_comparisons_against_zero_keep_the_opcode_bit() {
        for (compare, input, expected) in [
            (0x6ea0_8800, 0xffff_ffff_0000_0000, 0x0000_0000_ffff_ffff), // cmge
            (0x6ea0_9800, 0x0000_0000_ffff_ffff, u64::MAX), // cmle
        ] {
            let image = fixture(
                PLATFORM_IOS_SIMULATOR,
                &[
                    0x4e08_0c00, // dup v0.2d, x0
                    compare,     // cmge/cmle v0.4s, v0.4s, #0
                    0x9e66_0000, // fmov x0, d0
                    0xd65f_03c0, // ret
                ],
            );
            assert_eq!(
                execute_entry(&load_executable(&image).unwrap(), [input, 0], call_import).unwrap(),
                expected,
            );
        }
    }

    #[test]
    fn neon_cmtst_sets_all_bits_for_overlapping_lanes() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x4f00_0464, // movi v4.4s, #3
                0x4f00_0425, // movi v5.4s, #1
                0x4ee5_8c84, // cmtst v4.2d, v4.2d, v5.2d
                0x9e66_0080, // fmov x0, d4
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), u64::MAX);
    }

    #[test]
    fn narrows_neon_halfwords_to_bytes_without_saturation() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x4f05_a540, // movi v0.8h, #0xaa, lsl #8
                0x4f02_96a0, // orr v0.8h, #0x55
                0x0e21_2800, // xtn v0.8b, v0.8h
                0x9e66_0000, // fmov x0, d0
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(
            execute(load_executable(&image).unwrap()).unwrap(),
            0x5555_5555_5555_5555
        );
    }

    #[test]
    fn widens_unsigned_neon_byte_lanes() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x0f05_e540, // movi v0.8b, #0xaa
                0x2f08_a400, // ushll v0.8h, v0.8b, #0
                0x9e66_0000, // fmov x0, d0
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(
            execute(load_executable(&image).unwrap()).unwrap(),
            0x00aa_00aa_00aa_00aa
        );
    }

    #[test]
    fn converts_a_signed_integer_in_a_simd_register_to_float() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x2f00_0401, // mvni v1.2s, #0
                0x5e21_d820, // scvtf s0, s1
                0x9e66_0000, // fmov x0, d0
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(
            execute(load_executable(&image).unwrap()).unwrap(),
            u64::from((-1.0_f32).to_bits())
        );
    }

    #[test]
    fn broadcasts_a_simd_immediate_and_clears_the_upper_half() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_43ff, // sub sp, sp, #16
                0x6f07_e7e0, // movi v0.2d, #0xffffffffffffffff
                0x0f00_0420, // movi v0.2s, #1
                0x3d80_03e0, // str q0, [sp]
                0xa940_07e0, // ldp x0, x1, [sp]
                0xaa01_0000, // orr x0, x0, x1
                0x9100_43ff, // add sp, sp, #16
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(
            execute(load_executable(&image).unwrap()).unwrap(),
            0x0000_0001_0000_0001
        );
    }

    #[test]
    fn copies_simd_lane_data_and_preserves_guest_stack_alignment() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_43ff, // sub sp, sp, #16
                0x6f07_e7e0, // movi v0.2d, #0xffffffffffffffff
                0x3d80_03e0, // str q0, [sp]
                0xf940_07e0, // ldr x0, [sp, #8]
                0x9100_43ff, // add sp, sp, #16
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), u64::MAX);
    }

    #[test]
    fn allocates_guest_objects_with_space_for_inherited_fields() {
        let mut records = [0_u8; 32];
        records[8..12].copy_from_slice(&8_u32.to_le_bytes());
        records[24..28].copy_from_slice(&32_u32.to_le_bytes());
        let classes = BTreeMap::from([
            (
                0x100,
                GuestClass {
                    name: b"Child".to_vec(),
                    name_address: 0,
                    read_only: 0,
                    metaclass_read_only: 0,
                    category_instance_methods: Vec::new(),
                    category_class_methods: Vec::new(),
                    bundle_dir: None,
                },
            ),
            (
                0x200,
                GuestClass {
                    name: b"Parent".to_vec(),
                    name_address: 0,
                    read_only: 16,
                    metaclass_read_only: 0,
                    category_instance_methods: Vec::new(),
                    category_class_methods: Vec::new(),
                    bundle_dir: None,
                },
            ),
        ]);
        let mut objects = GuestObjects::default();
        let image = objects
            .allocate(
                0x100,
                &classes,
                |address| records.get(address as usize..),
                |class| Ok((class == 0x100).then_some(0x200)),
            )
            .unwrap();
        assert_eq!(image.bytes.len(), 32);
        assert_eq!(u64_at(&image.bytes, 0).unwrap(), 0x100);
        assert_eq!(objects.live[&image.address], (0x100, 1));
    }

    #[test]
    fn run_loop_timer_wakes_its_waiter_at_the_scheduled_date() {
        let mut foundation = FoundationState::new(0x1000);
        let timer = foundation
            .alloc(
                SyntheticObjectKind::RunLoopTimer {
                    callout: 0x200,
                    info: 0,
                    target_selector: None,
                    deadline: Some(200),
                    interval: Some(100),
                    valid: true,
                },
                false,
            )
            .unwrap();
        let mut record = RunLoopRecord::new();
        record.timers.push(timer);
        let mut sync = SyncState::default();
        sync.run_loops.insert(1, record);
        let mut thread = GuestThread::new(0, 1, 0x8000, 256, 0x100, HOST_RETURN, &[]);
        thread.state = ThreadState::BlockedOnRunLoop {
            run_loop: 1,
            return_pc: 0x104,
        };
        thread.run_loop_deadline = Some(300);
        let mut threads = [thread];
        wake_run_loop_deadlines(&mut threads, &sync, &foundation, 199);
        assert!(matches!(
            threads[0].state,
            ThreadState::BlockedOnRunLoop { .. }
        ));
        wake_run_loop_deadlines(&mut threads, &sync, &foundation, 200);
        assert_eq!(threads[0].state, ThreadState::Runnable);
        assert_eq!(threads[0].pc, 0x100);
    }

    #[test]
    fn keeps_view_parent_and_order_consistent_when_reattaching() {
        let mut hierarchy = ViewHierarchy::default();
        assert!(hierarchy.add(1, 2).unwrap());
        assert!(hierarchy.add(1, 3).unwrap());
        assert!(!hierarchy.add(1, 2).unwrap());
        assert_eq!(hierarchy.children[&1], [3, 2]);
        assert!(hierarchy.add(2, 1).is_err());
        assert!(!hierarchy.add(3, 2).unwrap());
        assert_eq!(hierarchy.children[&1], [3]);
        assert_eq!(hierarchy.parents[&2], 3);
        assert_eq!(hierarchy.remove_children(3), [2]);
        assert!(hierarchy.detach(3));
        assert!(hierarchy.parents.is_empty());
    }

    #[test]
    fn restores_guest_stack_and_registers_with_longjmp() {
        let code: Vec<_> = [
            0xa9b8_7bf3_u32,
            0xd280_0553,
            0x9100_43e0,
            0x9400_000b,
            0x3500_00e0, // cbnz w0, done
            0xd280_00f3,
            0xd100_83ff,
            0x9100_c3e0,
            0x5280_0001,
            0x9400_0006,
            0xd420_0000, // longjmp never returns here
            0x8b13_0000,
            0xa8c8_7bf3,
            0xd65f_03c0,
            0xd503_201f,
            0xd503_201f,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([(0x38, "__setjmp"), (0x3c, "__longjmp")]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::new(),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 43);
    }

    #[test]
    fn runs_guest_stack_block_copy_and_dispose_helpers() {
        let code: Vec<_> = [
            // Build a 48-byte stack block with a captured value of 7.
            0xa9bc_7bf3_u32,
            0x9100_43f3,
            0x1000_0388,
            0xf940_0108,
            0xf900_0268,
            0x52a0_4008,
            0xb900_0a68,
            0x1000_0328,
            0xf900_0e68,
            0xd280_00e8,
            0xf900_1268,
            0xaa13_03e0,
            // Copy the block, read its capture, then release the heap block.
            0x9400_0010,
            0xf940_1008,
            0xf900_1668,
            0xf900_1413,
            0x9400_000d,
            0xf940_1660,
            0xa8c4_7bf3,
            0xd65f_03c0,
            // Copy helper at 0x50 changes the capture to 42.
            0xd280_0548,
            0xf900_1008,
            0xd65f_03c0,
            // Dispose helper at 0x5c adds 100 to the result on the stack.
            0xf940_1408,
            0xf940_1509,
            0x9101_9129,
            0xf900_1509,
            0xd65f_03c0,
            // Import stubs, ISA slot, then block descriptor.
            0xd503_201f,
            0xd503_201f,
            0,
            0,
            0,
            0,
            48,
            0,
            0x50,
            0,
            0x5c,
            0,
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([(0x70, "__Block_copy"), (0x74, "__Block_release")]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::from([(0x78, "__NSConcreteStackBlock")]),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 142);
    }

    #[test]
    fn compares_and_branches_using_arithmetic_flags() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd280_0020, // mov x0, #1
                0xf100_081f, // cmp x0, #2
                0x5400_0063, // b.lo to mov #42
                0xd280_0000, // mov x0, #0
                0xd65f_03c0, // ret
                0xd280_0540, // mov x0, #42
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn guest_environment_lookup_validates_pointers_and_returns_null() {
        let mut code: Vec<_> = [
            0xa9bf_7be0_u32, // stp x0, x30, [sp, #-16]!
            0x1000_00a0,     // adr x0, string at byte 24
            0x9400_0005,     // bl to stub at byte 28
            0xf940_07fe,     // ldr x30, [sp, #8]
            0x9100_43ff,     // add sp, sp, #16
            0xd65f_03c0,     // ret
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        code.extend_from_slice(b"ABC\0");
        let mut image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([(28, "_getenv")]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::new(),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 0);
        image.text = &code[..code.len() - 1];
        assert!(
            execute_entry(&image, [0, 0], call_import)
                .unwrap_err()
                .contains("Unterminated guest string")
        );
    }

    #[test]
    fn resolves_relative_objective_c_method_using_selector_indirection() {
        let mut memory = [0; 128];
        memory[32..40].copy_from_slice(&48_u64.to_le_bytes());
        memory[48..52].copy_from_slice(&0x8000_000c_u32.to_le_bytes());
        memory[52..56].copy_from_slice(&1_u32.to_le_bytes());
        memory[56..60].copy_from_slice(&24_i32.to_le_bytes());
        memory[64..68].copy_from_slice(&(-24_i32).to_le_bytes());
        memory[80..88].copy_from_slice(&104_u64.to_le_bytes());
        memory[104..109].copy_from_slice(b"init\0");
        let class = GuestClass {
            name: b"Fixture".to_vec(),
            name_address: 0,
            read_only: 0,
            metaclass_read_only: 0,
            category_instance_methods: Vec::new(),
            category_class_methods: Vec::new(),
            bundle_dir: None,
        };
        let read = |address| memory.get(address as usize..);
        assert_eq!(
            guest_class_method(&class, b"init", read).unwrap(),
            Some((104, 40))
        );
        assert_eq!(guest_class_method(&class, b"other", read).unwrap(), None);
    }

    #[test]
    fn registers_classes_from_relocated_objective_c_metadata() {
        let mut command = [0; 152];
        command[64..68].copy_from_slice(&1_u32.to_le_bytes());
        let section = &mut command[72..];
        section[..16].copy_from_slice(b"__objc_classlist");
        section[32..40].copy_from_slice(&0x1000_u64.to_le_bytes());
        section[40..48].copy_from_slice(&8_u64.to_le_bytes());
        let base = 0x8000_u64;
        let mut bytes = vec![0; 160];
        bytes[..8].copy_from_slice(&(base + 0x1010).to_le_bytes());
        bytes[48..56].copy_from_slice(&(base + 0x1041).to_le_bytes());
        bytes[88..96].copy_from_slice(&(base + 0x1080).to_le_bytes());
        bytes[128..136].copy_from_slice(b"Fixture\0");
        let file = fixture(PLATFORM_IOS_SIMULATOR, &[0xd65f_03c0]);
        let mut image = load_executable(&file).unwrap();
        image.text_base = 0;
        image.data.push(DataSegment {
            address: 0x1000,
            bytes: &[],
            size: bytes.len(),
            writable: false,
            command: &command,
        });
        let mut data = [MappedData {
            address: base + 0x1000,
            writable: false,
            executable: false,
            bytes,
        }];
        let mut classes = BTreeMap::new();
        let mut synthetic_categories = BTreeMap::new();
        register_image_classes(
            &image,
            base,
            &[],
            &mut data,
            &BTreeMap::new(),
            &mut classes,
            &mut synthetic_categories,
            None,
        )
        .unwrap();
        assert_eq!(classes[&(base + 0x1010)].name, b"Fixture");
        assert_eq!(u64_at(&data[0].bytes, 48).unwrap(), base + 0x1042);
    }

    #[test]
    fn swift_metadata_lookup_wraps_plain_objective_c_classes() {
        // x19 keeps the return address across two import calls:
        // metadata = first(x0); x0 = second(metadata).
        let file = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xaa1e_03f3, // mov x19, x30
                0x9400_0004, // bl first import
                0x9400_0004, // bl second import
                0xaa13_03fe, // mov x30, x19
                0xd65f_03c0, // ret
                0xd65f_03c0, // first import stub
                0xd65f_03c0, // second import stub
            ],
        );
        let image = load_executable(&file).unwrap();
        let section_start = image.text_base + 0x1000;
        let class = section_start + 16;
        let object = section_start + 136;
        let read_only = section_start + 64;
        let mut command = [0; 152];
        command[64..68].copy_from_slice(&1_u32.to_le_bytes());
        let section = &mut command[72..];
        section[..16].copy_from_slice(b"__objc_classlist");
        section[32..40].copy_from_slice(&section_start.to_le_bytes());
        section[40..48].copy_from_slice(&8_u64.to_le_bytes());
        let mut bytes = [0; 144];
        bytes[..8].copy_from_slice(&class.to_le_bytes());
        bytes[88..96].copy_from_slice(&(section_start + 128).to_le_bytes());
        bytes[128..136].copy_from_slice(b"Fixture\0");
        bytes[136..144].copy_from_slice(&class.to_le_bytes());
        bytes[48..56].copy_from_slice(&read_only.to_le_bytes());

        // Without a second import, its stub simply returns the first result.
        let run = |bytes: &[u8], first: &'static str, second: Option<&'static str>, argument| {
            let mut guest = load_executable(&file).unwrap();
            guest.imports.insert(guest.entry + 20, first);
            if let Some(second) = second {
                guest.imports.insert(guest.entry + 24, second);
            }
            guest.data.push(DataSegment {
                address: section_start,
                bytes,
                size: bytes.len(),
                writable: false,
                command: &command,
            });
            execute_entry(&guest, [argument, 0], call_import)
        };
        let metadata = "_swift_getObjCClassMetadata";
        let unwrap = "_swift_getObjCClassFromMetadata";
        let object_type = "_swift_getObjectType";

        assert_eq!(run(&bytes, metadata, None, 0).unwrap(), 0);
        assert!(
            run(&bytes, metadata, None, section_start + 8)
                .unwrap_err()
                .contains("Unknown Objective-C class")
        );
        for (objc_flag, swift_flags, swift) in [
            (OBJC_CLASS_SWIFT_STABLE, 0, true),
            (OBJC_CLASS_SWIFT_LEGACY, 0, true),
            (OBJC_CLASS_SWIFT_LEGACY, SWIFT_CLASS_PRE_STABLE_ABI, true),
            (0, 0, false),
        ] {
            bytes[48..56].copy_from_slice(&(read_only | objc_flag).to_le_bytes());
            bytes[56..60].copy_from_slice(&swift_flags.to_le_bytes());
            // Swift classes are their own metadata. Plain classes get a heap wrapper,
            // and unwrapping either form restores the class.
            for first in [metadata, object_type] {
                let argument = if first == object_type { object } else { class };
                let wrapped = run(&bytes, first, None, argument).unwrap();
                assert_eq!(wrapped == class, swift, "{first} {objc_flag} {swift_flags}");
                if !swift {
                    assert!(wrapped >= GUEST_HEAP_BASE);
                }
                assert_eq!(run(&bytes, first, Some(unwrap), argument).unwrap(), class);
            }
        }
        assert!(
            run(&bytes, unwrap, None, section_start + 8)
                .unwrap_err()
                .contains("has no registered Objective-C class")
        );
    }

    #[test]
    fn resolves_bundle_libraries_using_only_declared_guest_search_paths() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("Demo.app");
        let frameworks = bundle.join("Frameworks");
        fs::create_dir_all(&frameworks).unwrap();
        let executable = bundle.join("Runner");
        let library = frameworks.join("Helper.dylib");
        fs::write(&executable, []).unwrap();
        fs::write(&library, []).unwrap();
        fs::write(temp.path().join("Outside.dylib"), []).unwrap();
        let paths = ["@executable_path", "@executable_path/Frameworks"];
        assert_eq!(
            resolve_guest_library(&executable, &paths, "@rpath/Helper.dylib").unwrap(),
            fs::canonicalize(library).unwrap()
        );
        assert!(resolve_guest_library(&executable, &paths, "@rpath/../Outside.dylib").is_err());
        assert!(resolve_guest_library(&executable, &paths, "/usr/lib/libSystem.B.dylib").is_err());
        assert!(resolve_guest_library(&executable, &[], "@rpath/Helper.dylib").is_err());
    }

    #[test]
    fn parses_a_simulator_library_without_requiring_an_entry_point() {
        let mut image = fixture(PLATFORM_IOS_SIMULATOR, &[0xd65f_03c0]);
        image[12..16].copy_from_slice(&MH_DYLIB.to_le_bytes());
        // Turn LC_MAIN into an unrelated command while preserving the fixture layout.
        image[128..132].copy_from_slice(&0_u32.to_le_bytes());
        assert!(load_executable(&image).is_err());
        assert!(load_image(&image, MH_DYLIB).is_ok());
    }

    #[test]
    fn selects_arm64_from_a_universal_executable() {
        let slice = fixture(PLATFORM_IOS_SIMULATOR, &[0x5280_0540, 0xd65f_03c0]);
        let header = [
            0xcafe_babe_u32,
            2,
            0x0100_0007,
            0,
            48,
            0,
            0,
            CPU_TYPE_ARM64,
            0,
            48,
            slice.len() as u32,
            0,
        ];
        let mut image: Vec<_> = header.into_iter().flat_map(u32::to_be_bytes).collect();
        image.extend(slice);
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
        assert!(load_executable(&image[..image.len() - 1]).is_err());
    }

    #[test]
    fn restores_a_stack_pair_with_pre_and_post_indexing() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd280_0540, // mov x0, #42
                0xa9bf_7be0, // stp x0, x30, [sp, #-16]!
                0xd280_0000, // mov x0, #0
                0xa8c1_7be0, // ldp x0, x30, [sp], #16
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn maps_file_data_and_zero_fill_with_segment_permissions() {
        const DATA: u32 = 0x1000;
        const ENTRY: u32 = 32 + 72 + 72 + 24 + 24;
        let mut words = vec![0xfeed_facf, CPU_TYPE_ARM64, 0, 2, 4, ENTRY - 32, 0, 0];
        words.extend([LC_SEGMENT_64, 72, 0x4554_5f5f, 0x5458, 0, 0]);
        let file_end = ENTRY + 32;
        words.extend([0, 1, 4096, 0, 0, 0, file_end, 0, 5, 5, 0, 0]);
        words.extend([LC_SEGMENT_64, 72, 0x4144_5f5f, 0x4154, 0, 0]);
        words.extend([DATA, 1, 16, 0, file_end, 0, 8, 0, 3, 3, 0, 0]);
        words.extend([LC_BUILD_VERSION, 24, PLATFORM_IOS_SIMULATOR, 0, 0, 0]);
        words.extend([LC_MAIN, 24, ENTRY, 0, 0, 0]);
        words.extend([
            0xb000_0001, // adrp x1, data
            0xf940_0022, // ldr x2, [x1]
            0xf940_0423, // ldr x3, [x1, #8] (zero fill)
            0x8b03_0042, // add x2, x2, x3
            0xf900_0422, // str x2, [x1, #8]
            0xaa01_03e4, // mov x4, x1
            0xf940_0480, // ldr x0, [x4, #8]
            0xd65f_03c0, // ret
            42,
            0, // data
        ]);
        let mut image: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
        let data_permissions = 32 + 72 + 60;
        image[data_permissions] = 1;
        let error = execute(load_executable(&image).unwrap()).unwrap_err();
        assert!(
            error.starts_with("Guest write outside writable memory"),
            "{error}"
        );
    }

    #[test]
    fn rejects_access_beyond_the_initial_stack_pointer() {
        for (instruction, expected) in [
            (0xf900_03e0, "Guest write outside writable memory"),
            (0xf940_03e0, "Guest read outside mapped memory"),
        ] {
            let image = fixture(PLATFORM_IOS_SIMULATOR, &[instruction, 0xd65f_03c0]);
            let error = execute(load_executable(&image).unwrap()).unwrap_err();
            assert!(error.starts_with(expected), "{error}");
        }
    }

    #[test]
    fn rejects_device_and_truncated_images() {
        assert!(load_executable(&fixture(2, &[0xd65f_03c0])).is_err());
        let image = fixture(PLATFORM_IOS_SIMULATOR, &[0x5280_0540, 0xd65f_03c0]);
        assert!(load_executable(&image[..image.len() - 1]).is_err());
    }

    #[test]
    fn executes_logical_halfword_multiply_simd_double_and_cas_instructions() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_43ff, // sub sp, sp, #16
                0x5280_1fe0, // mov w0, #0xff
                0x9240_1c00, // and x0, x0, #0xff
                0x5200_0000, // eor w0, w0, #1 -> 0xfe
                0x7900_03e0, // strh w0, [sp]
                0x7940_03e1, // ldrh w1, [sp] -> 0xfe
                0xd280_0042, // mov x2, #2
                0x9b02_7c23, // mul x3, x1, x2 -> 0x1fc (508)
                0xf900_03e3, // str x3, [sp]
                0xfd40_03e0, // ldr d0, [sp]
                0xfd00_07e0, // str d0, [sp, #8]
                0xf940_07e4, // ldr x4, [sp, #8] -> 508
                0xd280_0545, // mov x5, #42
                0xc8a4_7fe5, // cas x4, x5, [sp, #0] (matches 508 -> stores 42)
                0xf940_03e0, // ldr x0, [sp] -> 42
                0x9100_43ff, // add sp, sp, #16
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn allocates_resizes_and_frees_guest_heap_and_reads_default_rune_locale() {
        let code: Vec<_> = [
            0xa9bf_7be0_u32, // 0x00: stp x0, x30, [sp, #-16]!
            0xd280_0200,     // 0x04: mov x0, #16
            0x9400_0010,     // 0x08: bl _malloc (0x48)
            0xaa00_03f3,     // 0x0c: mov x19, x0
            0xd280_0541,     // 0x10: mov x1, #42
            0xf900_0001,     // 0x14: str x1, [x0]
            0xd280_0401,     // 0x18: mov x1, #32
            0x9400_000c,     // 0x1c: bl _realloc (0x4c)
            0xaa00_03f3,     // 0x20: mov x19, x0
            0xf940_0274,     // 0x24: ldr x20, [x19]
            0xaa13_03e0,     // 0x28: mov x0, x19
            0x9400_0009,     // 0x2c: bl _free (0x50)
            0xb000_0008,     // 0x30: adrp x8, 0x1000
            0xf940_0108,     // 0x34: ldr x8, [x8] (__DefaultRuneLocale)
            0x3940_0109,     // 0x38: ldrb w9, [x8] ('R')
            0x8b09_0280,     // 0x3c: add x0, x20, x9 (42 + b'R')
            0xa8c1_7be1,     // 0x40: ldp x1, x30, [sp], #16
            0xd65f_03c0,     // 0x44: ret
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([(0x48, "_malloc"), (0x4c, "_realloc"), (0x50, "_free")]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::from([(0x1000, "__DefaultRuneLocale")]),
        };
        assert_eq!(
            execute_entry(&image, [0, 0], call_import).unwrap(),
            42 + u64::from(b'R')
        );
    }

    #[test]
    fn dispatches_guest_class_methods_and_synthetic_foundation_messages() {
        // Test +[NSString stringWithUTF8String:] -> -[NSString UTF8String] -> _strlen.
        let mut code: Vec<_> = [
            0xa9bf_7be0_u32, // 0x00: stp x0, x30, [sp, #-16]!
            0xb000_0008,     // 0x04: adrp x8, 0x1000
            0xf940_0100,     // 0x08: ldr x0, [x8] (_OBJC_CLASS_$_NSString)
            0x1000_01c1,     // 0x0c: adr x1, "stringWithUTF8String:" (0x44)
            0x1000_0282,     // 0x10: adr x2, "hello" (0x60)
            0x9400_000a,     // 0x14: bl _objc_msgSend (0x3c)
            0x1000_0281,     // 0x18: adr x1, "UTF8String" (0x68)
            0x9400_0008,     // 0x1c: bl _objc_msgSend (0x3c)
            0x9400_0008,     // 0x20: bl _strlen (0x40)
            0xa8c1_7be1,     // 0x24: ldp x1, x30, [sp], #16
            0xd65f_03c0,     // 0x28: ret
            0xd503_201f,     // 0x2c: nop
            0xd503_201f,     // 0x30: nop
            0xd503_201f,     // 0x34: nop
            0xd503_201f,     // 0x38: nop
            0xd503_201f,     // 0x3c: stub (_objc_msgSend)
            0xd503_201f,     // 0x40: stub (_strlen)
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        // 0x44: "stringWithUTF8String:\0" (22 bytes -> pad to 0x60 = 28 bytes)
        code.extend_from_slice(b"stringWithUTF8String:\0\0\0\0\0\0\0");
        assert_eq!(code.len(), 0x60);
        // 0x60: "hello\0\0\0" (8 bytes -> 0x68)
        code.extend_from_slice(b"hello\0\0\0");
        assert_eq!(code.len(), 0x68);
        // 0x68: "UTF8String\0"
        code.extend_from_slice(b"UTF8String\0");
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([(0x3c, "_objc_msgSend"), (0x40, "_strlen")]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::from([(0x1000, "_OBJC_CLASS_$_NSString")]),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 5);
    }

    #[test]
    fn executes_scalar_fp_fixed_point_and_bit_reversal_instructions() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd280_00e0, // mov x0, #7
                0x9e63_0000, // ucvtf d0, x0 -> 7.0
                0x1e65_1001, // fmov d1, #12.0
                0x1e61_0800, // fmul d0, d0, d1 -> 84.0
                0x1e60_1002, // fmov d2, #2.0
                0x1e62_1800, // fdiv d0, d0, d2 -> 42.0
                0x9e64_0000, // fcvtas x0, d0 -> 42
                0x5ac0_0001, // rbit w1, w0
                0x5ac0_0021, // rbit w1, w1 -> 42
                0xaa01_03e0, // mov x0, x1
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 42);
    }

    #[test]
    fn runs_dispatch_once_f_exactly_once_and_allocates_thread_local_storage() {
        let code: Vec<_> = [
            0xa9bf_7be0_u32, // 0x00: stp x0, x30, [sp, #-16]!
            0xd100_43ff,     // 0x04: sub sp, sp, #16
            0xf900_03ff,     // 0x08: str xzr, [sp] (predicate = 0)
            0x9100_03e0,     // 0x0c: mov x0, sp
            0xd280_0541,     // 0x10: mov x1, #42 (context)
            0x1000_0182,     // 0x14: adr x2, init_fn (0x44)
            0x9400_0010,     // 0x18: bl _dispatch_once_f (0x58)
            0x9100_03e0,     // 0x1c: mov x0, sp
            0xd280_0c61,     // 0x20: mov x1, #99 (ignored on 2nd call)
            0x1000_0102,     // 0x24: adr x2, init_fn (0x44)
            0x9400_000d,     // 0x28: bl _dispatch_once_f (0x58)
            0xb000_0000,     // 0x2c: adrp x0, 0x1000 (tlv descriptor)
            0xf940_0008,     // 0x30: ldr x8, [x0] (__tlv_bootstrap)
            0xd63f_0100,     // 0x34: blr x8
            0xf940_0000,     // 0x38: ldr x0, [x0] (should be 42)
            0x9100_43ff,     // 0x3c: add sp, sp, #16
            0xa8c1_7be1,     // 0x40: ldp x1, x30, [sp], #16
            0xd65f_03c0, // 0x44? Wait: init_fn must be after ret! Put ret at 0x44, init_fn at 0x48!
            0xd503_201f, // 0x48: init_fn placeholder
            0xd503_201f, // 0x4c
            0xd503_201f, // 0x50
            0xd503_201f, // 0x54
            0xd503_201f, // 0x58: stub _dispatch_once_f
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let mut code = code;
        // Patch adr x2 targets to 0x48: from 0x14 (+0x34 -> 0x1000_01a2), from 0x24 (+0x24 -> 0x1000_0122)
        code[0x14..0x18].copy_from_slice(&0x1000_01a2_u32.to_le_bytes());
        code[0x24..0x28].copy_from_slice(&0x1000_0122_u32.to_le_bytes());
        // init_fn at 0x48: store x0 (context) into TLV slot, then ret
        let init_fn: [u32; 7] = [
            0xa9bf_7bf3, // 0x48: stp x19, x30, [sp, #-16]!
            0xaa00_03f3, // 0x4c: mov x19, x0
            0xb000_0000, // 0x50: adrp x0, 0x1000
            0xf940_0008, // 0x54: ldr x8, [x0]
            0xd63f_0100, // 0x58: blr x8
            0xf900_0013, // 0x5c: str x19, [x0]
            0xa8c1_7bf3, // 0x60: ldp x19, x30, [sp], #16
        ];
        // Resize and place ret at 0x64, stub at 0x68
        code.truncate(0x48);
        for word in init_fn {
            code.extend_from_slice(&word.to_le_bytes());
        }
        code.extend_from_slice(&0xd65f_03c0_u32.to_le_bytes()); // 0x64: ret
        code.extend_from_slice(&0xd503_201f_u32.to_le_bytes()); // 0x68: stub
        // Patch bl _dispatch_once_f to 0x68: from 0x18 (+0x50 -> 0x9400_0014), from 0x28 (+0x40 -> 0x9400_0010)
        code[0x18..0x1c].copy_from_slice(&0x9400_0014_u32.to_le_bytes());
        code[0x28..0x2c].copy_from_slice(&0x9400_0010_u32.to_le_bytes());
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([(0x68, "_dispatch_once_f")]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::from([(0x1000, "__tlv_bootstrap")]),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 42);
    }

    #[test]
    fn spawns_guest_pthread_synchronizes_with_mutex_and_condvar_and_joins() {
        // Main thread allocates mutex(0..64), cond(64..128), flag(128..136), tid(136..144) on stack,
        // spawns worker(sp), waits on cond until flag != 0, joins worker, returns flag + retval (40 + 2 = 42).
        let code: Vec<_> = [
            0xa9bf_7bf3_u32, // 0x00: stp x19, x30, [sp, #-16]!
            0xd102_83ff,     // 0x04: sub sp, sp, #160
            0xf900_43ff,     // 0x08: str xzr, [sp, #128] (flag = 0)
            0x9102_23e0,     // 0x0c: add x0, sp, #136 (&tid)
            0xd280_0001,     // 0x10: mov x1, #0 (attr)
            0x1000_01e2,     // 0x14: adr x2, worker (0x50 -> +0x3c -> 0x1000_01e2)
            0x9100_03e3,     // 0x18: mov x3, sp (arg = shared struct)
            0x9400_001f,     // 0x1c: bl _pthread_create (0x98)
            0x9100_03e0,     // 0x20: mov x0, sp (&mutex)
            0x9400_001f,     // 0x24: bl _pthread_mutex_lock (0xa0)
            0x9101_03e0,     // 0x28: add x0, sp, #64 (&cond)
            0x9100_03e1,     // 0x2c: mov x1, sp (&mutex)
            0x9400_001f,     // 0x30: bl _pthread_cond_wait (0xac)
            0x9100_03e0,     // 0x34: mov x0, sp (&mutex)
            0x9400_001c,     // 0x38: bl _pthread_mutex_unlock (0xa4)
            0xf940_47e0,     // 0x3c: ldr x0, [sp, #136] (tid)
            0x9102_43e1,     // 0x40: add x1, sp, #144 (&retval)
            0x9400_0017,     // 0x44: bl _pthread_join (0x9c)
            0xf940_43e8,     // 0x48: ldr x8, [sp, #128] (flag = 40)
            0xf940_4be9,     // 0x4c: ldr x9, [sp, #144] (retval = 2)
            0x8b09_0100,     // 0x50: add x0, x8, x9 -> 42
            0x9102_83ff,     // 0x54: add sp, sp, #160
            0xa8c1_7bf3,     // 0x58: ldp x19, x30, [sp], #16
            0xd65f_03c0,     // 0x5c: ret
            // worker(x0 = shared) at 0x60:
            0xa9bf_7bf3, // 0x60: stp x19, x30, [sp, #-16]!
            0xaa00_03f3, // 0x64: mov x19, x0
            0x9400_000e, // 0x68: bl _pthread_mutex_lock (0xa0)
            0xd280_0508, // 0x6c: mov x8, #40
            0xf900_4268, // 0x70: str x8, [x19, #128] (flag = 40)
            0x9101_0260, // 0x74: add x0, x19, #64 (&cond)
            0x9400_000d, // 0x78: bl _pthread_cond_signal (0xa8)
            0xaa13_03e0, // 0x7c: mov x0, x19 (&mutex)
            0x9400_0009, // 0x80: bl _pthread_mutex_unlock (0xa4)
            0xd280_0040, // 0x84: mov x0, #2 (retval = 2)
            0xa8c1_7bf3, // 0x88: ldp x19, x30, [sp], #16
            0xd65f_03c0, // 0x8c: ret
            0xd503_201f, // 0x90: nop
            0xd503_201f, // 0x94: nop
            0xd503_201f, // 0x98: _pthread_create
            0xd503_201f, // 0x9c: _pthread_join
            0xd503_201f, // 0xa0: _pthread_mutex_lock
            0xd503_201f, // 0xa4: _pthread_mutex_unlock
            0xd503_201f, // 0xa8: _pthread_cond_signal
            0xd503_201f, // 0xac: _pthread_cond_wait
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let mut code = code;
        // Patch adr x2 at 0x14 to target worker at 0x60 (+0x4c -> immhi=0x13 << 5 = 0x260 -> 0x1000_0262).
        code[0x14..0x18].copy_from_slice(&0x1000_0262_u32.to_le_bytes());
        // Patch bl offsets:
        // 0x1c -> 0x98 (+0x7c = 31 = 0x1f): 0x9400_001f (already exact!)
        // 0x24 -> 0xa0 (+0x7c = 31 = 0x1f): 0x9400_001f (already exact!)
        // 0x30 -> 0xac (+0x7c = 31 = 0x1f): 0x9400_001f (already exact!)
        // 0x38 -> 0xa4 (+0x6c = 27 = 0x1b)
        code[0x38..0x3c].copy_from_slice(&0x9400_001b_u32.to_le_bytes());
        // 0x44 -> 0x9c (+0x58 = 22 = 0x16)
        code[0x44..0x48].copy_from_slice(&0x9400_0016_u32.to_le_bytes());
        // 0x68 -> 0xa0 (+0x38 = 14 = 0x0e): already exact!
        // 0x78 -> 0xa8 (+0x30 = 12 = 0x0c)
        code[0x78..0x7c].copy_from_slice(&0x9400_000c_u32.to_le_bytes());
        // 0x80 -> 0xa4 (+0x24 = 9 = 0x09): already exact!
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([
                (0x98, "_pthread_create"),
                (0x9c, "_pthread_join"),
                (0xa0, "_pthread_mutex_lock"),
                (0xa4, "_pthread_mutex_unlock"),
                (0xa8, "_pthread_cond_signal"),
                (0xac, "_pthread_cond_wait"),
            ]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::new(),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 42);
    }

    #[test]
    fn executes_vector_add_cnt_uaddlv_and_math_pow_import() {
        let code: Vec<_> = [
            0xa9bf_7be0_u32, // 0x00: stp x0, x30, [sp, #-16]!
            0xd280_0060,     // 0x04: mov x0, #3
            0x9e63_0000,     // 0x08: ucvtf d0, x0 (3.0)
            0xd280_0041,     // 0x0c: mov x1, #2
            0x9e63_0021,     // 0x10: ucvtf d1, x1 (2.0)
            0x9400_0008,     // 0x14: bl _pow (0x34) -> d0 = 9.0
            0x9e64_0000,     // 0x18: fcvtas x0, d0 -> 9 (0b1001, popcount = 2)
            0x9e67_0000,     // 0x1c: fmov d0, x0
            0x0e20_5800,     // 0x20: cnt.8b v0, v0
            0x2e30_3800,     // 0x24: uaddlv.8b h0, v0 -> 2
            0x1e26_0000,     // 0x28: fmov w0, s0 -> 2
            0xa8c1_7be1,     // 0x2c: ldp x1, x30, [sp], #16
            0xd65f_03c0,     // 0x30: ret
            0xd503_201f,     // 0x34: stub _pow
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([(0x34, "_pow")]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::new(),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 2);
    }

    #[test]
    fn stops_infinite_branches_and_reports_unknown_instructions() {
        let code: Vec<_> = [0xd503_201fu32, 0x17ff_ffff]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        assert!(
            execute(Executable {
                text: &code,
                text_base: 0,
                entry: 0,
                imports: BTreeMap::new(),
                data: Vec::new(),
                exports: &[],
                rebases: Vec::new(),
                rpaths: Vec::new(),
                dependencies: Vec::new(),
                binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
                pointer_imports: BTreeMap::new(),
            })
            .unwrap_err()
            .starts_with("Simulator instruction budget exhausted after 200000 steps. Guest threads: main Runnable")
        );
        assert!(
            execute(Executable {
                text: &[0; 4],
                text_base: 0,
                entry: 0,
                imports: BTreeMap::new(),
                data: Vec::new(),
                exports: &[],
                rebases: Vec::new(),
                rpaths: Vec::new(),
                dependencies: Vec::new(),
                binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
                pointer_imports: BTreeMap::new(),
            })
            .unwrap_err()
            .starts_with("Unsupported ARM64 opcode")
        );
    }

    #[test]
    fn executes_neon_shift_compare_permute_fp_fma_and_structure_stores() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0xd100_83ff, // sub sp, sp, #32
                0xd280_0020, // mov x0, #1
                0x4e08_0c01, // dup v1.2d, x0 -> [1, 1]
                0x4f7f_5421, // shl v1.2d, v1.2d, #63 -> [INT64_MIN, INT64_MIN]
                0x4ee0_a821, // cmlt v1.2d, v1.2d, #0 -> [u64::MAX, u64::MAX]
                0x4e81_1822, // uzp1 v2.4s, v1.4s, v1.4s -> [u32::MAX; 4]
                0x0e61_2842, // xtn v2.4h, v2.4s -> [0xffff; 4]
                0x2e70_a842, // umaxv h2, v2.4h -> 0xffff
                0x1e26_0048, // fmov w8, s2 -> 0xffff
                0x1e60_1003, // fmov d3, #2.0
                0x1e61_1004, // fmov d4, #3.0
                0x1e62_9005, // fmov d5, #5.0
                0x1f44_1465, // fmadd d5, d3, d4, d5 -> 2*3 + 5 = 11.0
                0x7ee3_d4a5, // fabd d5, d5, d3 -> |11.0 - 2.0| = 9.0
                0x1e64_20a0, // fcmp d5, d4 (9.0 > 3.0 -> GT)
                0x1e63_c4a0, // fccmp d5, d3, #0, gt -> compares 9.0 vs 2.0 (GT)
                0x9a9f_d7e9, // cset x9, gt -> 1
                0x9e78_00aa, // fcvtzs x10, d5 -> 9
                0x4e08_0d46, // dup v6.2d, x10 -> [9, 9]
                0x4e08_0d27, // dup v7.2d, x9 -> [1, 1]
                0x4c00_8fe6, // st2 {v6.2d, v7.2d}, [sp] -> [9, 1, 9, 1]
                0xf940_03eb, // ldr x11, [sp] -> 9
                0xf940_07ec, // ldr x12, [sp, #8] -> 1
                0x8b0c_0160, // add x0, x11, x12 -> 10
                0x8b08_0000, // add x0, x0, x8 -> 10 + 0xffff = 65545
                0x9100_83ff, // add sp, sp, #32
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 65545);
    }

    #[test]
    fn dispatch_semaphore_try_wait_returns_nonzero_without_blocking() {
        let code: Vec<_> = [
            0xa9bf_7be1_u32, // stp x1, x30, [sp, #-16]!
            0xd280_0000,     // mov x0, #0 (initial count 0)
            0x9400_0007,     // bl _dispatch_semaphore_create (0x24)
            0xd280_0001,     // mov x1, #0 (DISPATCH_TIME_NOW)
            0x9400_0006,     // bl _dispatch_semaphore_wait (0x28)
            0xa8c1_7be1,     // ldp x1, x30, [sp], #16
            0xd65f_03c0,     // ret
            0xd503_201f,     // 0x1c: nop
            0xd503_201f,     // 0x20: nop
            0xd503_201f,     // 0x24: stub _dispatch_semaphore_create
            0xd503_201f,     // 0x28: stub _dispatch_semaphore_wait
        ]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
        let image = Executable {
            text: &code,
            text_base: 0,
            entry: 0,
            imports: BTreeMap::from([
                (0x24, "_dispatch_semaphore_create"),
                (0x28, "_dispatch_semaphore_wait"),
            ]),
            data: Vec::new(),
            exports: &[],
            rebases: Vec::new(),
            rpaths: Vec::new(),
            dependencies: Vec::new(),
            binding_ordinals: BTreeMap::new(),
            flutter_hooks: FlutterHooks::default(),
            pointer_imports: BTreeMap::new(),
        };
        assert_eq!(execute_entry(&image, [0, 0], call_import).unwrap(), 1);
    }

    /// Developer coverage probe: `YCODE_OPCODE_PROBE=<file of hex words>` runs each
    /// SIMD/FP encoding once and prints those the interpreter does not decode.
    #[test]
    #[ignore]
    fn probe_simd_opcode_coverage_from_file() {
        let Some(path) = std::env::var_os("YCODE_OPCODE_PROBE") else {
            return;
        };
        let list = fs::read_to_string(path).unwrap();
        let mut missing = Vec::new();
        for line in list.lines() {
            let Ok(word) = u32::from_str_radix(line.trim(), 16) else {
                continue;
            };
            let image = fixture(PLATFORM_IOS_SIMULATOR, &[word, 0xd65f_03c0]);
            let loaded = load_executable(&image).unwrap();
            if let Err(error) = execute(loaded)
                && error.starts_with("Unsupported ARM64 opcode")
            {
                missing.push(word);
            }
        }
        for word in &missing {
            println!("MISSING {word:08x}");
        }
        println!("{} unsupported encodings", missing.len());
    }

    #[test]
    fn executes_neon_fmov_by_element_fcvt_scalar_dup_and_ins() {
        let image = fixture(
            PLATFORM_IOS_SIMULATOR,
            &[
                0x0f03_f600, // fmov v0.2s, #1.0 -> [1.0, 1.0]
                0x0f00_f401, // fmov v1.2s, #2.0 -> [2.0, 2.0]
                0x0f01_f402, // fmov v2.2s, #8.0 -> [8.0, 8.0]
                0x6e0c_0441, // ins v1.s[1], v2.s[0] -> [2.0, 8.0]
                0x0f80_9020, // fmul v0.2s, v1.2s, v0.s[0] -> [2.0, 8.0]
                0x0f81_9000, // fmul v0.2s, v0.2s, v1.s[0] -> [4.0, 16.0]
                0x0e61_7800, // fcvtl v0.2d, v0.2s -> [4.0f64, 16.0f64]
                0x0e61_6800, // fcvtn v0.2s, v0.2d -> [4.0f32, 16.0f32]
                0x5e0c_0403, // dup s3, v0.s[1] -> 16.0f32
                0x5e04_0404, // dup s4, v0.s[0] -> 4.0f32
                0x1e24_2863, // fadd s3, s3, s4 -> 20.0f32
                0x9e38_0060, // fcvtzs x0, s3 -> 20
                0xd65f_03c0, // ret
            ],
        );
        assert_eq!(execute(load_executable(&image).unwrap()).unwrap(), 20);
    }

    #[test]
    fn mutable_nsstrings_do_not_alias_interned_strings() {
        let mut strings = BTreeMap::new();
        let mut memory = Vec::new();
        let editable = allocate_nsstring(b"old", true, &mut strings, &mut memory).unwrap();
        let snapshot = intern_nsstring(b"old", &mut strings, &mut memory).unwrap();
        assert_ne!(editable, snapshot);
        replace_nsstring(editable, "néw".as_bytes().to_vec(), &mut strings, &mut memory).unwrap();
        assert_eq!(strings[&snapshot], b"old");
        assert_eq!(strings[&editable], "néw".as_bytes());
        assert_eq!(
            &memory[0].bytes[simulator_strings::UTF8_BIAS as usize..],
            b"n\xc3\xa9w\0",
        );
    }
}
