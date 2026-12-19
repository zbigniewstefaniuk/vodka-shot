mod route;

use std::ffi::c_void;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use larp_gpu::flight::{Measured, PARTS};
use larp_loader::callhook::{self, Regs};

use route::{Pose, Route};

const BUILD: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";
const SWITCH: &str = "LARP_FLIGHT";
const ROUTE: &str = include_str!("flight/citysweep.txt");
const IDENTITY_SHOWN: usize = 16;

const KEY_F12: i32 = 0x7B;
const KEY_DOWN: u16 = 0x8000;
const KEY_PRESSED_SINCE: u16 = 0x0001;

const FOV_DEGREES: f32 = 60.0;
const ROTATION_ORDER: u64 = 2;
const CLOCK: Clock = Clock { hours: 17, minutes: 45 };
const WEATHER: &str = "sunny";

const STEADY: Duration = Duration::from_secs(5);
const PATIENCE: Duration = Duration::from_secs(120);
const ARRIVAL_METRES: f32 = 5.0;
const TELEPORT_FIRST_LOOK: u32 = 3;
const TELEPORT_RETRY_TICKS: u32 = 60;
const TELEPORT_MAX_TICKS: u32 = 900;
const TELEPORT_MAX_WAIT: Duration = Duration::from_secs(60);
const POSITION_EVERY: Duration = Duration::from_secs(10);
const RETAKES_LOGGED: u32 = 5;
const LOWEST_DIRECTOR: usize = 0x1_0000;

const SCRIPT_CALL: usize = 0x3DE_1F10;
const SCRIPT_CALL_HEAD: [u8; 14] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x30];
const SCRIPT_CALL_PROLOGUE: usize = 6;
const FRAME_NUMBER: usize = 0xA94_37AC;
const PLAYER_PED: usize = 0xAB5_6E38;
const TLS_SCRIPT_THREAD: usize = 0x1478;
const TLS_VM_READY: usize = 0xF48;
const THREAD_INSTANCE: usize = 0x8;
const THREAD_CALLS: usize = 0x60;

const DIRECTOR: usize = 0x4EE_7630;
const CREATE: usize = 0x5A7_34C0;
const CREATE_BODY: usize = CREATE + 0x0F;
const DESTROY: usize = 0x57F_3240;
const START: usize = 0x5B7_EDC0;
const STOP: usize = 0x18E_DFA0;
const STOP_HEAD: [u8; 12] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28];
const HELD_FROM: usize = 0x18E_DDE6;
const FOCUS: usize = 0x275_FF60;
const CLEAR_FOCUS: usize = 0x588_5500;
const FOCUS_STATE: usize = 0xAB5_6F20;
const LOCK_ENTER: usize = 0x4B40;
const LOCK_LEAVE: usize = 0x4D9_DAB0;
const SCRIPT_LOCK: usize = 0xAAD_44E0;
const RENDER_STATE: usize = 0x258;
const DEFAULT_SCRIPTED_CAMERA: u32 = 0x0192_86A9;

mod handler {
    pub(super) const PLAYER_PED_ID: usize = 0x450_4480;
    pub(super) const GET_ENTITY_COORDS: usize = 0x3C0_9D00;
    pub(super) const FREEZE_ENTITY_POSITION: usize = 0x3C0_8A00;
    pub(super) const SET_ENTITY_INVINCIBLE: usize = 0x3C1_4370;
    pub(super) const START_PLAYER_TELEPORT: usize = 0x450_9330;
    pub(super) const UPDATE_PLAYER_TELEPORT: usize = 0x450_AC70;
    pub(super) const IS_PLAYER_TELEPORT_ACTIVE: usize = 0x450_3460;
    pub(super) const STOP_PLAYER_TELEPORT: usize = 0x450_93D0;
    pub(super) const REQUEST_COLLISION_AT_COORD: usize = 0x446_9E80;
    pub(super) const HAS_COLLISION_LOADED_AROUND_ENTITY: usize = 0x3C0_CE60;
    pub(super) const GET_IS_LOADING_SCREEN_ACTIVE: usize = 0x3CC_E040;
    pub(super) const IS_SCREEN_FADED_IN: usize = 0x3CD_48C0;
    pub(super) const SET_CLOCK_TIME: usize = 0x3CD_69A0;
    pub(super) const SET_WEATHER_TYPE: usize = 0x3E9_20D0;
    pub(super) const SET_CAM_ACTIVE: usize = 0x3CD_64A0;
    pub(super) const DOES_CAM_EXIST: usize = 0x3CD_0250;
    pub(super) const SET_CAM_COORD: usize = 0x3CD_6540;
    pub(super) const SET_CAM_ROT: usize = 0x3CD_67E0;
    pub(super) const SET_CAM_FOV: usize = 0x3CD_6640;
}

struct Site {
    name: &'static str,
    rva: usize,
    bytes: &'static [u8],
}

const SITES: [Site; 11] = [
    Site { name: "script call", rva: SCRIPT_CALL, bytes: &SCRIPT_CALL_HEAD },
    Site { name: "script camera director", rva: DIRECTOR, bytes: &[0x48, 0x8B, 0x05, 0xB9, 0x76, 0xB1, 0x04, 0xC3] },
    Site {
        name: "create camera",
        rva: CREATE,
        bytes: &[
            0x56, 0x57, 0x48, 0x83, 0xEC, 0x28, 0x80, 0x3D, 0xCB, 0xC4, 0x10, 0x05, 0x01, 0x75, 0x66, 0x48, 0x89, 0xCF,
            0x89, 0xD1, 0xBA, 0x88, 0xCE, 0x12,
        ],
    },
    Site {
        name: "destroy camera",
        rva: DESTROY,
        bytes: &[
            0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x89, 0xCE, 0x89, 0xD1, 0xE8, 0x8F, 0x77, 0x34, 0xFC, 0x48,
            0x85, 0xC0, 0x74, 0x57, 0x48, 0x8D,
        ],
    },
    Site {
        name: "start rendering",
        rva: START,
        bytes: &[
            0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x20, 0x85, 0xD2, 0x75, 0x15, 0xC7, 0x81, 0x58, 0x02,
            0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        ],
    },
    Site {
        name: "stop rendering",
        rva: STOP,
        bytes: &[
            0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x85, 0xD2, 0x75, 0x17, 0xC7, 0x81,
            0x58, 0x02, 0x00, 0x00, 0x03, 0x00,
        ],
    },
    Site {
        name: "streaming focus",
        rva: FOCUS,
        bytes: &[
            0xC7, 0x05, 0xB6, 0x6F, 0x3F, 0x08, 0x02, 0x00, 0x00, 0x00, 0xC5, 0xF8, 0x28, 0x01, 0xC5, 0xF8, 0x29, 0x05,
            0xBA, 0x6F, 0x3F, 0x08, 0xC5, 0xF8,
        ],
    },
    Site {
        name: "clear streaming focus",
        rva: CLEAR_FOCUS,
        bytes: &[0xC7, 0x05, 0x16, 0x1A, 0x2D, 0x05, 0x00, 0x00, 0x00, 0x00, 0xC3],
    },
    Site {
        name: "lock enter",
        rva: LOCK_ENTER,
        bytes: &[
            0x41, 0x57, 0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x8B, 0x69, 0x1C, 0x48, 0x8B, 0x19,
            0x65, 0x48, 0x8B, 0x04, 0x25, 0x58,
        ],
    },
    Site {
        name: "lock leave",
        rva: LOCK_LEAVE,
        bytes: &[
            0x48, 0x8B, 0x01, 0xFF, 0x49, 0x10, 0x75, 0x2A, 0x49, 0xB8, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF,
            0x44, 0x8D, 0x48, 0xFF, 0x48, 0x89,
        ],
    },
    Site { name: "script lock", rva: 0x3CD_64AF, bytes: &[0x48, 0x8D, 0x3D, 0x2A, 0xE0, 0xDF, 0x06] },
];

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(key: i32) -> i16;
    fn GetForegroundWindow() -> *mut c_void;
    fn GetWindowThreadProcessId(window: *mut c_void, process: *mut u32) -> u32;
}

static TITLE: OnceLock<Title> = OnceLock::new();
static FLIGHT: OnceLock<Mutex<Flight>> = OnceLock::new();
static LAST_FRAME: AtomicU32 = AtomicU32::new(u32::MAX);
static BUSY: AtomicBool = AtomicBool::new(false);
static BROKEN: AtomicBool = AtomicBool::new(false);
static KEY_WAS_DOWN: AtomicBool = AtomicBool::new(false);
static GUARDED: AtomicUsize = AtomicUsize::new(0);
static STOP_ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static HELD_BACK: AtomicU32 = AtomicU32::new(0);

struct Clock {
    hours: u32,
    minutes: u32,
}

#[repr(C)]
struct CallContext {
    args: *mut u64,
    results: *mut u64,
    argc: i32,
    retc: u32,
}

#[repr(C, align(16))]
struct Cells([u64; 16]);

#[repr(C, align(16))]
struct Float4([f32; 4]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ped([u64; 2]);

#[derive(Debug, Clone, Copy)]
struct Title {
    base: usize,
}

pub(super) fn install(hash: &str, base: usize) {
    if std::env::var(SWITCH).is_ok_and(|value| value.trim() == "1") {
        arm(hash, base);
    }
}

fn arm(hash: &str, base: usize) {
    if base == 0 || !hash.eq_ignore_ascii_case(BUILD) {
        tracing::warn!("flight: off, {SWITCH}=1 but this build of the title has no flight");
        return;
    }
    let route = match Route::parse(ROUTE) {
        Ok(route) => route,
        Err(why) => {
            tracing::error!("flight: off, the route does not parse: {why}");
            return;
        }
    };
    for site in &SITES {
        // SAFETY: the hash pins the image mapped at `base`; every site lies in its code.
        let found = unsafe { std::slice::from_raw_parts((base + site.rva) as *const u8, site.bytes.len()) };
        if found != site.bytes {
            tracing::warn!("flight: off, unexpected code at title+{:#x} ({})", site.rva, site.name);
            return;
        }
    }
    // SAFETY: bytes checked above, the title not started, `stop_entry` passes StopRendering's arguments on unchanged.
    if let Err(e) = unsafe { larp_loader::detour(base + STOP, &STOP_HEAD, &[], stop_entry as *const () as usize, &STOP_ORIGINAL) } {
        tracing::warn!("flight: off, StopRendering not hooked: {e}");
        return;
    }
    let identity = route::identity(ROUTE);
    tracing::info!(
        "flight: armed ({SWITCH}=1), F12 flies {} (route hash {}), measured from {:.1} to {:.1} s of {:.1} s",
        route.name,
        &identity[..IDENTITY_SHOWN],
        route.measured_from,
        route.measured_until,
        route.length
    );
    let _ = TITLE.set(Title { base });
    let _ = FLIGHT.set(Mutex::new(Flight { route, identity, stage: Stage::Idle }));
    // SAFETY: head checked above, its first six bytes three whole position-independent pushes, the title not started.
    if let Err(e) = unsafe { callhook::hook_entry(base + SCRIPT_CALL, &SCRIPT_CALL_HEAD[..SCRIPT_CALL_PROLOGUE], before_script_call) } {
        tracing::warn!("flight: off, the script call not hooked: {e}");
    }
}

unsafe extern "C" fn before_script_call(regs: *mut Regs) {
    let Some(&title) = TITLE.get() else { return };
    let frame = title.frame();
    if LAST_FRAME.load(Ordering::Relaxed) == frame || BROKEN.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: the thunk passes this call's saved registers.
    let thread = unsafe { (*regs).rcx } as usize;
    if !title.outermost_script(thread) || BUSY.swap(true, Ordering::Acquire) {
        return;
    }
    LAST_FRAME.store(frame, Ordering::Relaxed);
    if std::panic::catch_unwind(AssertUnwindSafe(|| tick(title))).is_err() {
        BROKEN.store(true, Ordering::Relaxed);
        GUARDED.store(0, Ordering::Release);
        larp_gpu::flight::stop_measuring();
        tracing::error!("flight: the tick panicked, no more flights in this session");
    }
    BUSY.store(false, Ordering::Release);
}

fn tick(title: Title) {
    let pressed = key_pressed();
    if let Some(flight) = FLIGHT.get() {
        flight.lock().unwrap_or_else(PoisonError::into_inner).step(title, pressed);
    }
}

fn key_pressed() -> bool {
    // SAFETY: a plain read of the keyboard's state.
    let state = unsafe { GetAsyncKeyState(KEY_F12) } as u16;
    let down = state & KEY_DOWN != 0;
    let was_down = KEY_WAS_DOWN.swap(down, Ordering::Relaxed);
    window_focused() && (state & KEY_PRESSED_SINCE != 0 || (down && !was_down))
}

fn window_focused() -> bool {
    let mut process = 0u32;
    // SAFETY: plain Win32 calls; a null window gives process 0.
    unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    process == std::process::id()
}

#[unsafe(naked)]
extern "win64" fn stop_entry() {
    core::arch::naked_asm!("mov r9, [rsp]", "jmp {guarded}", guarded = sym stop_guarded)
}

extern "win64" fn stop_guarded(director: usize, blend_ms: u32, flag: u8, from: usize) {
    if director != 0 && director == GUARDED.load(Ordering::Acquire) {
        let base = TITLE.get().map_or(0, |title| title.base);
        let caller = from.wrapping_sub(base);
        if caller == HELD_FROM {
            let held = HELD_BACK.fetch_add(1, Ordering::Relaxed) + 1;
            if held == 1 {
                tracing::info!("flight: held back the title's stop of the flight camera, blend {blend_ms} ms");
            }
            return;
        }
        tracing::warn!("flight: let through a stop of the flight camera from title+{caller:#x}, blend {blend_ms} ms");
    }
    // SAFETY: the function as it was, stored by the detour before it went in.
    let original: extern "win64" fn(usize, u32, u8) = unsafe { std::mem::transmute(STOP_ORIGINAL.load(Ordering::Acquire)) };
    original(director, blend_ms, flag);
}

#[unsafe(naked)]
unsafe extern "win64" fn past_check(_director: usize, _metadata: u32, _body: usize) -> i32 {
    core::arch::naked_asm!("push rsi", "push rdi", "sub rsp, 0x28", "jmp r8")
}

fn title_block() -> Option<usize> {
    let index = larp_loader::title_tls_index()?;
    let array: usize;
    // SAFETY: the thread's TLS array pointer (TEB+0x58), a plain load.
    unsafe { std::arch::asm!("mov {}, gs:[0x58]", out(reg) array, options(nostack, readonly, preserves_flags)) };
    if array == 0 {
        return None;
    }
    // SAFETY: the array has a slot for every TLS index of the process.
    let block = unsafe { ((array + index as usize * 8) as *const usize).read() };
    (block != 0).then_some(block)
}

fn vector([x, y, z]: [f32; 3]) -> [u64; 2] {
    [u64::from(x.to_bits()) | u64::from(y.to_bits()) << 32, u64::from(z.to_bits())]
}

fn point([xy, z]: [u64; 2]) -> [f32; 3] {
    [f32::from_bits(xy as u32), f32::from_bits((xy >> 32) as u32), f32::from_bits(z as u32)]
}

fn arrived(at: [f32; 3], to: [f32; 3]) -> bool {
    (at[0] - to[0]).hypot(at[1] - to[1]) <= ARRIVAL_METRES
}

fn steady(since: &mut Option<Instant>, ready: bool, now: Instant) -> bool {
    if !ready {
        *since = None;
        return false;
    }
    now.duration_since(*since.get_or_insert(now)) >= STEADY
}

impl Title {
    fn read<T: Copy>(self, at: usize) -> T {
        // SAFETY: an aligned value in the title's `.data`, its TLS or one of its live objects.
        unsafe { (at as *const T).read_volatile() }
    }

    fn frame(self) -> u32 {
        self.read(self.base + FRAME_NUMBER)
    }

    fn player_exists(self) -> bool {
        self.read::<usize>(self.base + PLAYER_PED) != 0
    }

    fn streaming_focus(self) -> u32 {
        self.read(self.base + FOCUS_STATE)
    }

    fn outermost_script(self, thread: usize) -> bool {
        let Some(block) = title_block() else { return false };
        thread != 0
            && self.read::<u8>(block + TLS_VM_READY) != 0
            && self.read::<usize>(block + TLS_SCRIPT_THREAD) == thread
            && self.read::<u32>(thread + THREAD_CALLS) == 1
            && self.read::<usize>(thread + THREAD_INSTANCE) != 0
    }

    fn native(self, handler: usize, args: &[u64], results: u32) -> [u64; 2] {
        let mut input = Cells([0; 16]);
        input.0[..args.len()].copy_from_slice(args);
        let mut output = Cells([0; 16]);
        let mut context = CallContext {
            args: input.0.as_mut_ptr(),
            results: if results == 0 { std::ptr::null_mut() } else { output.0.as_mut_ptr() },
            argc: args.len() as i32,
            retc: results,
        };
        // SAFETY: a handler of this build, `fn(context)`, on a script thread in its outermost call, with the cells it reads.
        let call: extern "win64" fn(*mut CallContext) = unsafe { std::mem::transmute(self.base + handler) };
        call(&mut context);
        [output.0[0], output.0[1]]
    }

    fn flag(self, handler: usize, args: &[u64]) -> bool {
        self.native(handler, args, 1)[0] & 0xFF != 0
    }

    fn player(self) -> Ped {
        Ped(self.native(handler::PLAYER_PED_ID, &[], 2))
    }

    fn coords(self, ped: Ped) -> [f32; 3] {
        point(self.native(handler::GET_ENTITY_COORDS, &[ped.0[0], ped.0[1], 1], 2))
    }

    fn freeze(self, ped: Ped, on: bool) {
        self.native(handler::FREEZE_ENTITY_POSITION, &[ped.0[0], ped.0[1], u64::from(on)], 0);
    }

    fn invincible(self, ped: Ped, on: bool) {
        self.native(handler::SET_ENTITY_INVINCIBLE, &[ped.0[0], ped.0[1], u64::from(on)], 0);
    }

    fn start_teleport(self, to: [f32; 3]) {
        let [xy, z] = vector(to);
        self.native(handler::START_PLAYER_TELEPORT, &[0, xy, z, 0, 0, 0, 0, 0, 0], 0);
    }

    fn teleport_active(self) -> bool {
        self.flag(handler::IS_PLAYER_TELEPORT_ACTIVE, &[])
    }

    fn teleport_done(self) -> bool {
        self.flag(handler::UPDATE_PLAYER_TELEPORT, &[0])
    }

    fn stop_teleport(self) {
        self.native(handler::STOP_PLAYER_TELEPORT, &[], 0);
    }

    fn request_collision(self, at: [f32; 3]) {
        self.native(handler::REQUEST_COLLISION_AT_COORD, &vector(at), 0);
    }

    fn collision_loaded(self, ped: Ped) -> bool {
        self.flag(handler::HAS_COLLISION_LOADED_AROUND_ENTITY, &ped.0)
    }

    fn settled(self) -> bool {
        self.player_exists()
            && self.collision_loaded(self.player())
            && !self.flag(handler::GET_IS_LOADING_SCREEN_ACTIVE, &[])
            && self.flag(handler::IS_SCREEN_FADED_IN, &[])
    }

    fn set_conditions(self) {
        self.native(handler::SET_CLOCK_TIME, &[u64::from(CLOCK.hours), u64::from(CLOCK.minutes), 0, 0], 0);
        let weather = u64::from(larp_hle::native_actions::joaat(WEATHER));
        self.native(handler::SET_WEATHER_TYPE, &[weather, 1, 1, 0, 0, 0, 0], 0);
    }

    fn camera_exists(self, camera: i32) -> bool {
        self.flag(handler::DOES_CAM_EXIST, &[u64::from(camera as u32)])
    }

    fn place(self, camera: i32, pose: &Pose) {
        let camera = u64::from(camera as u32);
        let [xy, z] = vector(pose.at);
        self.native(handler::SET_CAM_COORD, &[camera, xy, z], 0);
        let [pitch_roll, heading] = vector([pose.pitch.to_radians(), 0.0, pose.heading.to_radians()]);
        self.native(handler::SET_CAM_ROT, &[camera, pitch_roll, heading, ROTATION_ORDER, 0], 0);
    }

    fn show(self, camera: i32) {
        let camera = u64::from(camera as u32);
        self.native(handler::SET_CAM_FOV, &[camera, u64::from(FOV_DEGREES.to_bits())], 0);
        self.native(handler::SET_CAM_ACTIVE, &[camera, 1], 0);
    }

    fn director(self) -> usize {
        // SAFETY: a leaf of this build, checked at install.
        let director: extern "win64" fn() -> usize = unsafe { std::mem::transmute(self.base + DIRECTOR) };
        director()
    }

    fn locked<R>(self, inside: impl FnOnce() -> R) -> R {
        // SAFETY: the title's lock functions, checked at install with the lea that names the lock.
        let enter: extern "win64" fn(usize) = unsafe { std::mem::transmute(self.base + LOCK_ENTER) };
        // SAFETY: as above.
        let leave: extern "win64" fn(usize) = unsafe { std::mem::transmute(self.base + LOCK_LEAVE) };
        enter(self.base + SCRIPT_LOCK);
        let result = inside();
        leave(self.base + SCRIPT_LOCK);
        result
    }

    fn create_camera(self, director: usize) -> i32 {
        // SAFETY: prologue and skipped flag check verified at install, the thunk builds the same frame, the live director.
        self.locked(|| unsafe { past_check(director, DEFAULT_SCRIPTED_CAMERA, self.base + CREATE_BODY) })
    }

    fn destroy_camera(self, director: usize, camera: i32) {
        // SAFETY: checked at install; it ignores a handle the director does not own.
        let destroy: extern "win64" fn(usize, i32) = unsafe { std::mem::transmute(self.base + DESTROY) };
        self.locked(|| destroy(director, camera));
    }

    fn render(self, director: usize, on: bool) {
        let at = self.base + if on { START } else { STOP };
        // SAFETY: StartRendering or StopRendering, checked at install, on the live director.
        let render: extern "win64" fn(usize, u32, u8) = unsafe { std::mem::transmute(at) };
        render(director, 0, 1);
    }

    fn render_state(self, director: usize) -> u32 {
        self.read(director + RENDER_STATE)
    }

    fn focus(self, pose: &Pose) {
        let [x, y, z] = pose.at;
        let [vx, vy, vz] = pose.velocity;
        let at = Float4([x, y, z, 0.0]);
        let velocity = Float4([vx, vy, vz, 0.0]);
        // SAFETY: checked at install; it reads both vectors 16-byte aligned.
        let focus: extern "win64" fn(*const Float4, *const Float4) = unsafe { std::mem::transmute(self.base + FOCUS) };
        focus(&at, &velocity);
    }

    fn clear_focus(self) {
        // SAFETY: checked at install.
        let clear: extern "win64" fn() = unsafe { std::mem::transmute(self.base + CLEAR_FOCUS) };
        clear();
    }

    fn release_player(self) {
        if self.player_exists() {
            let player = self.player();
            self.freeze(player, false);
            self.invincible(player, false);
        }
    }
}

struct Flight {
    route: Route,
    identity: String,
    stage: Stage,
}

enum Stage {
    Idle,
    Settling { asked: Instant, steady_since: Option<Instant> },
    Teleporting(Teleport),
    Loading { since: Instant, steady_since: Option<Instant> },
    Flying(Flying),
}

struct Teleport {
    to: [f32; 3],
    waited: u32,
    asked: u32,
    since: Instant,
}

enum Arrival {
    Underway,
    There([f32; 3]),
    Missed([f32; 3]),
}

struct Flying {
    camera: i32,
    director: usize,
    started: Instant,
    segment: Segment,
    retakes: u32,
    retakes_before_measuring: u32,
    logged: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Segment {
    Warmup,
    Measured,
    Cooldown,
}

enum Next {
    Stay,
    Go(Stage),
    Landed,
    Off(String),
}

impl Teleport {
    fn start(title: Title, to: [f32; 3]) -> Teleport {
        title.start_teleport(to);
        Teleport { to, waited: 0, asked: 0, since: Instant::now() }
    }

    fn step(&mut self, title: Title) -> Arrival {
        self.waited += 1;
        if self.waited < TELEPORT_FIRST_LOOK {
            return Arrival::Underway;
        }
        let active = title.teleport_active();
        let at = title.coords(title.player());
        let capped = self.waited >= TELEPORT_MAX_TICKS && self.since.elapsed() >= TELEPORT_MAX_WAIT;
        if active && !capped {
            return Arrival::Underway;
        }
        if active || !arrived(at, self.to) {
            if capped {
                if active {
                    title.stop_teleport();
                }
                return Arrival::Missed(at);
            }
            if self.waited - self.asked >= TELEPORT_RETRY_TICKS {
                self.asked = self.waited;
                title.start_teleport(self.to);
            }
            return Arrival::Underway;
        }
        title.teleport_done();
        Arrival::There(at)
    }
}

impl Flight {
    fn step(&mut self, title: Title, pressed: bool) {
        let next = if pressed {
            if matches!(self.stage, Stage::Idle) {
                tracing::info!("flight: asked for with F12, waiting for {} s of steady play", STEADY.as_secs());
                Next::Go(Stage::Settling { asked: Instant::now(), steady_since: None })
            } else {
                Next::Off("stopped with F12".into())
            }
        } else {
            self.advance(title)
        };
        match next {
            Next::Stay => {}
            Next::Go(stage) => self.stage = stage,
            Next::Landed => {
                if let Stage::Flying(flying) = &self.stage {
                    land(title, flying);
                    tracing::info!(
                        "flight: done, retakes={} held_back={}",
                        flying.retakes,
                        HELD_BACK.load(Ordering::Relaxed)
                    );
                }
                self.stage = Stage::Idle;
            }
            Next::Off(why) => self.off(title, &why),
        }
    }

    fn advance(&mut self, title: Title) -> Next {
        let now = Instant::now();
        match &mut self.stage {
            Stage::Idle => Next::Stay,
            Stage::Settling { asked, steady_since } => {
                if steady(steady_since, title.settled(), now) {
                    let to = self.route.player;
                    tracing::info!("flight: play is steady, the player sent to x={} y={} z={}", to[0], to[1], to[2]);
                    Next::Go(Stage::Teleporting(Teleport::start(title, to)))
                } else if now.duration_since(*asked) >= PATIENCE {
                    Next::Off(format!("no steady play within {} s", PATIENCE.as_secs()))
                } else {
                    Next::Stay
                }
            }
            Stage::Teleporting(trip) => {
                if !title.player_exists() {
                    return Next::Off("the player's ped went away during the teleport".into());
                }
                match trip.step(title) {
                    Arrival::Underway => Next::Stay,
                    Arrival::Missed(at) => Next::Off(format!(
                        "the player is not at the start after {} ticks (at x={:.1} y={:.1})",
                        trip.waited, at[0], at[1]
                    )),
                    Arrival::There(at) => {
                        let player = title.player();
                        title.request_collision(trip.to);
                        title.freeze(player, true);
                        title.invincible(player, true);
                        title.set_conditions();
                        tracing::info!(
                            "flight: the player arrived after {} ticks at x={:.1} y={:.1} z={:.1}, frozen; {:02}:{:02} {WEATHER}",
                            trip.waited,
                            at[0],
                            at[1],
                            at[2],
                            CLOCK.hours,
                            CLOCK.minutes
                        );
                        Next::Go(Stage::Loading { since: now, steady_since: None })
                    }
                }
            }
            Stage::Loading { since, steady_since } => {
                let ready = title.streaming_focus() == 0 && title.settled();
                if steady(steady_since, ready, now) {
                    match take_off(title, &self.route) {
                        Ok(flying) => {
                            tracing::info!(
                                "flight: take-off over {} (route hash {}), camera {}",
                                self.route.name,
                                &self.identity[..IDENTITY_SHOWN],
                                flying.camera
                            );
                            Next::Go(Stage::Flying(flying))
                        }
                        Err(why) => Next::Off(why),
                    }
                } else if now.duration_since(*since) >= PATIENCE {
                    Next::Off(format!("the start did not load within {} s", PATIENCE.as_secs()))
                } else {
                    Next::Stay
                }
            }
            Stage::Flying(flying) => fly(title, &self.route, &self.identity, flying),
        }
    }

    fn off(&mut self, title: Title, why: &str) {
        match &self.stage {
            Stage::Idle | Stage::Settling { .. } => {}
            Stage::Teleporting(_) => {
                if title.teleport_active() {
                    title.stop_teleport();
                }
            }
            Stage::Loading { .. } => title.release_player(),
            Stage::Flying(flying) => {
                if flying.segment == Segment::Measured {
                    larp_gpu::flight::stop_measuring();
                }
                land(title, flying);
            }
        }
        tracing::warn!("flight: off, {why}; nothing measured is reported");
        self.stage = Stage::Idle;
    }
}

fn take_off(title: Title, route: &Route) -> Result<Flying, String> {
    let director = title.director();
    if director < LOWEST_DIRECTOR {
        return Err(format!("no script camera director ({director:#x})"));
    }
    let camera = title.create_camera(director);
    if camera < 0 {
        return Err("the title made no script camera".into());
    }
    let pose = route.pose(0.0);
    title.place(camera, &pose);
    title.show(camera);
    HELD_BACK.store(0, Ordering::Relaxed);
    GUARDED.store(director, Ordering::Release);
    title.render(director, true);
    title.focus(&pose);
    title.set_conditions();
    let now = Instant::now();
    Ok(Flying {
        camera,
        director,
        started: now,
        segment: Segment::Warmup,
        retakes: 0,
        retakes_before_measuring: 0,
        logged: now,
    })
}

fn fly(title: Title, route: &Route, identity: &str, flying: &mut Flying) -> Next {
    let t = flying.started.elapsed().as_secs_f32();
    if !title.player_exists() {
        return Next::Off(format!("the player's ped went away {t:.1} s in"));
    }
    if !title.camera_exists(flying.camera) {
        return Next::Off(format!("the title removed the camera {t:.1} s in"));
    }
    let state = title.render_state(flying.director);
    if state > 1 {
        title.render(flying.director, true);
        flying.retakes += 1;
        if flying.retakes <= RETAKES_LOGGED {
            tracing::warn!("flight: the title stopped showing the camera (state {state}) {t:.1} s in, taken back");
        }
    }
    if flying.segment == Segment::Warmup && t >= route.measured_from {
        larp_gpu::flight::start_measuring();
        flying.segment = Segment::Measured;
        flying.retakes_before_measuring = flying.retakes;
        tracing::info!("flight: measuring from {t:.1} s");
    }
    if flying.segment == Segment::Measured && t >= route.measured_until {
        report(route, identity, larp_gpu::flight::stop_measuring(), flying.retakes - flying.retakes_before_measuring);
        flying.segment = Segment::Cooldown;
    }
    if t >= route.length {
        return Next::Landed;
    }
    let pose = route.pose(t);
    title.place(flying.camera, &pose);
    title.focus(&pose);
    if flying.logged.elapsed() >= POSITION_EVERY {
        flying.logged = Instant::now();
        tracing::info!(
            "flight: t={t:.1} x={:.1} y={:.1} z={:.1} heading={:.1}",
            pose.at[0],
            pose.at[1],
            pose.at[2],
            pose.heading.rem_euclid(360.0)
        );
    }
    Next::Stay
}

fn land(title: Title, flying: &Flying) {
    GUARDED.store(0, Ordering::Release);
    title.render(flying.director, false);
    title.destroy_camera(flying.director, flying.camera);
    title.clear_focus();
    title.release_player();
}

fn report(route: &Route, identity: &str, measured: Option<Measured>, retakes: u32) {
    let Some(measured) = measured else {
        tracing::warn!("flight: no frame was presented in the measured part");
        return;
    };
    tracing::info!(
        "flight: measured route={} hash={} retakes={retakes} {}",
        route.name,
        &identity[..IDENTITY_SHOWN],
        measured.whole
    );
    for (index, part) in measured.parts.iter().enumerate() {
        if let Some(part) = part {
            tracing::info!("flight: part {}/{PARTS} {part}", index + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_pack_two_coordinates_to_a_cell() {
        let at = [1.5, -2.25, 30.0];
        assert_eq!(point(vector(at)), at);
        assert_eq!(vector([1.0, 0.0, 0.0])[0], u64::from(1.0f32.to_bits()));
        assert_eq!(vector([0.0, 1.0, 0.0])[0], u64::from(1.0f32.to_bits()) << 32);
    }

    #[test]
    fn arrival_counts_only_the_ground_distance() {
        assert!(arrived([0.0, 0.0, 100.0], [3.0, 4.0, 0.0]));
        assert!(!arrived([0.0, 0.0, 0.0], [3.0, 4.1, 0.0]));
    }

    #[test]
    fn play_is_steady_after_five_unbroken_seconds() {
        let start = Instant::now();
        let mut since = None;
        assert!(!steady(&mut since, true, start));
        assert!(!steady(&mut since, true, start + Duration::from_secs(4)));
        assert!(!steady(&mut since, false, start + Duration::from_secs(5)));
        assert!(!steady(&mut since, true, start + Duration::from_secs(6)));
        assert!(steady(&mut since, true, start + Duration::from_secs(11)));
    }

    #[test]
    fn the_hooked_heads_are_the_checked_bytes() {
        assert_eq!(SITES[0].bytes, SCRIPT_CALL_HEAD);
        assert_eq!(&SITES[5].bytes[..STOP_HEAD.len()], STOP_HEAD);
    }
}
