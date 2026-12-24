//! The root side of the phone mirror: `su -c "<server> mirror-root <width> <bit rate>"`.
//!
//! It lives exactly as long as one viewer. The screen goes out on stdout as raw H.264 from Android's
//! own `screenrecord`; commands come in on stdin, one per line, already checked by the server:
//!   `touch <down|move|up> <finger> <x> <y>`   x and y in 0..=10000 of the picture
//!   `key <name>`   `text <printable ASCII>`
//! Touches are written straight to the touchscreen's input device and keys to a small virtual one,
//! because Android's `input` command needs almost a second for each. When stdin closes, whatever the
//! reason, the recorder stops, the finger is lifted and a screen that was dark is dark again.

use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::{BufRead as _, Write as _},
    os::{fd::AsRawFd as _, unix::fs::OpenOptionsExt as _, unix::process::CommandExt as _},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const BTN_TOUCH: u16 = 0x14a;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_TOUCH_MAJOR: u16 = 0x30;
const ABS_MT_TOUCH_MINOR: u16 = 0x31;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const ABS_MT_PRESSURE: u16 = 0x3a;
const INPUT_PROP_DIRECT: usize = 1;

const UI_DEV_CREATE: u32 = 0x5501;
const UI_SET_EVBIT: u32 = 0x4004_5564;
const UI_SET_KEYBIT: u32 = 0x4004_5565;

/// `screenrecord` stops by itself after three minutes; the next one starts at once.
const RECORDER_SECONDS: &str = "180";
pub const FULL: i64 = 10_000;
pub const FINGERS: i64 = 3;

/// Names the browser may send, with their Linux key codes. No letters: a device with letters would
/// make Android treat it as a hardware keyboard and restart the apps on screen.
pub const KEYS: [(&str, u16); 16] = [
    ("back", 158),
    ("home", 172),
    ("recents", 580),
    ("power", 116),
    ("wake", 143),
    ("sleep", 142),
    ("volume-up", 115),
    ("volume-down", 114),
    ("enter", 28),
    ("delete", 14),
    ("forward-delete", 111),
    ("tab", 15),
    ("up", 103),
    ("down", 108),
    ("left", 105),
    ("right", 106),
];

pub fn key(name: &str) -> Option<u16> {
    KEYS.iter().find(|(known, _)| *known == name).map(|(_, code)| *code)
}

fn ioctl(file: &File, request: u32, argument: *mut libc::c_void) -> bool {
    unsafe { libc::ioctl(file.as_raw_fd(), request as _, argument) >= 0 }
}

fn read_request(number: u32, size: usize) -> u32 {
    0x8000_0000 | ((size as u32) << 16) | (0x45 << 8) | number
}

fn bits(file: &File, number: u32) -> [u8; 96] {
    let mut found = [0u8; 96];
    ioctl(file, read_request(number, found.len()), found.as_mut_ptr().cast());
    found
}

fn has(bits: &[u8], bit: usize) -> bool {
    bits.get(bit / 8).is_some_and(|byte| byte & (1 << (bit % 8)) != 0)
}

/// The largest value of an axis (`EVIOCGABS`).
fn maximum(file: &File, axis: u16) -> i32 {
    let mut info = [0i32; 6];
    ioctl(file, read_request(0x40 + u32::from(axis), 24), info.as_mut_ptr().cast());
    info[2]
}

fn events(list: &[(u16, u16, i32)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(list.len() * 24);
    for (kind, code, value) in list {
        // The kernel fills in the time.
        out.extend_from_slice(&[0u8; std::mem::size_of::<libc::timeval>()]);
        out.extend_from_slice(&kind.to_ne_bytes());
        out.extend_from_slice(&code.to_ne_bytes());
        out.extend_from_slice(&value.to_ne_bytes());
    }
    out
}

/// From a point of the picture to one of the panel, which never rotates.
pub fn on_panel(x: i64, y: i64, rotation: u8, width: i64, height: i64) -> (i64, i64) {
    let (x, y) = (x.clamp(0, FULL), y.clamp(0, FULL));
    let (across, down) = match rotation {
        1 => (FULL - y, x),
        2 => (FULL - x, FULL - y),
        3 => (y, FULL - x),
        _ => (x, y),
    };
    (across * width / FULL, down * height / FULL)
}

struct Touch {
    device: File,
    width: i64,
    height: i64,
    last_slot: i64,
    pressure: i32,
    button: bool,
    next_id: i32,
    down: [bool; FINGERS as usize],
    pressed: Instant,
}

/// A click can arrive as "down" and "up" at the same moment; no finger is that quick.
const SHORTEST_TAP: Duration = Duration::from_millis(30);

impl Touch {
    /// The panel people touch: a direct input device with positions for several fingers.
    fn find() -> Option<Self> {
        let mut paths: Vec<_> = std::fs::read_dir("/dev/input").ok()?.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        paths.into_iter().find_map(|path| {
            let device = OpenOptions::new().read(true).write(true).custom_flags(libc::O_CLOEXEC).open(path).ok()?;
            let axes = bits(&device, 0x20 + u32::from(EV_ABS));
            let direct = has(&bits(&device, 0x09), INPUT_PROP_DIRECT);
            if !direct || ![ABS_MT_SLOT, ABS_MT_POSITION_X, ABS_MT_POSITION_Y].iter().all(|axis| has(&axes, *axis as usize)) {
                return None;
            }
            let button = has(&bits(&device, 0x20 + u32::from(EV_KEY)), BTN_TOUCH as usize);
            Some(Self {
                width: maximum(&device, ABS_MT_POSITION_X).max(1).into(),
                height: maximum(&device, ABS_MT_POSITION_Y).max(1).into(),
                last_slot: maximum(&device, ABS_MT_SLOT).into(),
                pressure: maximum(&device, ABS_MT_PRESSURE) / 4,
                button,
                next_id: 40_000,
                down: [false; FINGERS as usize],
                pressed: Instant::now(),
                device,
            })
        })
    }

    fn send(&mut self, action: &str, finger: i64, x: i64, y: i64, rotation: u8) {
        let Some(index) = usize::try_from(finger).ok().filter(|index| *index < self.down.len()) else {
            return;
        };
        // The last slots, so that a real finger on the glass keeps its own.
        let mut list = vec![(EV_ABS, ABS_MT_SLOT, (self.last_slot - finger).max(0) as i32)];
        let (px, py) = on_panel(x, y, rotation, self.width, self.height);
        let first = !self.down.contains(&true);
        match action {
            "down" if !self.down[index] => {
                self.next_id = if self.next_id >= 60_000 { 40_000 } else { self.next_id + 1 };
                self.down[index] = true;
                self.pressed = Instant::now();
                list.push((EV_ABS, ABS_MT_TRACKING_ID, self.next_id));
                if first && self.button {
                    list.push((EV_KEY, BTN_TOUCH, 1));
                }
                list.extend([
                    (EV_ABS, ABS_MT_POSITION_X, px as i32),
                    (EV_ABS, ABS_MT_POSITION_Y, py as i32),
                    (EV_ABS, ABS_MT_TOUCH_MAJOR, 8),
                    (EV_ABS, ABS_MT_TOUCH_MINOR, 8),
                ]);
                if self.pressure > 0 {
                    list.push((EV_ABS, ABS_MT_PRESSURE, self.pressure));
                }
            }
            "move" if self.down[index] => {
                list.extend([(EV_ABS, ABS_MT_POSITION_X, px as i32), (EV_ABS, ABS_MT_POSITION_Y, py as i32)]);
            }
            "up" if self.down[index] => {
                self.down[index] = false;
                std::thread::sleep(SHORTEST_TAP.saturating_sub(self.pressed.elapsed()));
                list.push((EV_ABS, ABS_MT_TRACKING_ID, -1));
                if self.button && !self.down.contains(&true) {
                    list.push((EV_KEY, BTN_TOUCH, 0));
                }
            }
            _ => return,
        }
        list.push((EV_SYN, 0, 0));
        let _ = self.device.write_all(&events(&list));
    }

    fn lift(&mut self) {
        for finger in 0..FINGERS {
            self.send("up", finger, 0, 0, 0);
        }
    }
}

/// A virtual device that has only the keys above.
fn keypad() -> Option<File> {
    let mut device = OpenOptions::new().write(true).custom_flags(libc::O_CLOEXEC).open("/dev/uinput").ok()?;
    let set = |request: u32, value: u16| unsafe {
        libc::ioctl(device.as_raw_fd(), request as _, libc::c_int::from(value)) >= 0
    };
    if !set(UI_SET_EVBIT, EV_KEY) || !KEYS.iter().all(|(_, code)| set(UI_SET_KEYBIT, *code)) {
        return None;
    }
    // struct uinput_user_dev: name, identity (virtual bus), effects, then four tables of 64 axes.
    let mut description = vec![0u8; 80 + 8 + 4 + 4 * 64 * 4];
    let name = b"cloud-mirror";
    description[..name.len()].copy_from_slice(name);
    description[80..82].copy_from_slice(&6u16.to_ne_bytes());
    device.write_all(&description).ok()?;
    if !ioctl(&device, UI_DEV_CREATE, std::ptr::null_mut()) {
        return None;
    }
    Some(device)
}

fn press(device: &mut Option<File>, code: u16) {
    if let Some(device) = device {
        let _ = device.write_all(&events(&[(EV_KEY, code, 1), (EV_SYN, 0, 0)]));
        std::thread::sleep(Duration::from_millis(30));
        let _ = device.write_all(&events(&[(EV_KEY, code, 0), (EV_SYN, 0, 0)]));
    }
}

/// `input text` reads `%s` as a space, so that pair is typed in two parts.
pub fn typed(text: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut previous = ' ';
    for letter in text.chars().filter(|c| *c == ' ' || c.is_ascii_graphic()) {
        if previous == '%' && letter == 's' {
            parts.push(String::new());
        }
        let last = parts.last_mut().expect("never empty");
        if letter == ' ' { last.push_str("%s") } else { last.push(letter) }
        previous = letter;
    }
    parts.retain(|part| !part.is_empty());
    parts
}

fn quiet(program: &str, arguments: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    command
}

fn output(program: &str, arguments: &[&str]) -> String {
    quiet(program, arguments)
        .stdout(Stdio::piped())
        .output()
        .map(|run| String::from_utf8_lossy(&run.stdout).into_owned())
        .unwrap_or_default()
}

fn after<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    text.split_once(name).map(|(_, rest)| rest.split_whitespace().next().unwrap_or_default())
}

fn current_rotation() -> Option<u8> {
    after(&output("dumpsys", &["input"]), "SurfaceOrientation:")?.parse().ok().filter(|r| *r < 4)
}

/// Not „is the display on”: a phone that shows its clock while asleep has the display on, and
/// neither shows its apps nor answers to touches. `None`: Android did not say.
fn awake_in(power: &str) -> Option<bool> {
    ["getWakefulnessLocked()=", "mWakefulness="].iter().find_map(|name| after(power, name)).map(|state| state == "Awake")
}

fn awake() -> bool {
    awake_in(&output("dumpsys", &["power"])).unwrap_or(true)
}

/// Removes only the swipe screen; a PIN, if there is one, still has to be entered.
fn pass_swipe_screen() {
    let _ = quiet("wm", &["dismiss-keyguard"]).status();
}

fn wake(shared: &Shared, keys: &Keys) {
    for attempt in 0..3 {
        // Closing turns the screen off; it must not be lit again after that.
        if shared.stopping.load(Ordering::SeqCst) {
            return;
        }
        if attempt < 2 {
            let _ = keys.send(key("wake").ok_or(String::new()));
        } else {
            // Slower, but it does not need the virtual keypad.
            let _ = quiet("input", &["keyevent", "224"]).status();
        }
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(200));
            if awake() {
                return pass_swipe_screen();
            }
        }
    }
}

type Keys = mpsc::Sender<Result<u16, String>>;

struct Shared {
    stopping: AtomicBool,
    /// Turned off with the Power button of the page: it stays off until the next command.
    resting: AtomicBool,
    rotation: AtomicU8,
    /// Milliseconds since the start, at the last command.
    used: AtomicU64,
    recorder: Mutex<Option<Child>>,
}

fn record(shared: &Shared, short: u32, long: u32, rate: &str) {
    let mut failures = 0;
    while !shared.stopping.load(Ordering::SeqCst) && failures < 4 {
        let turned = shared.rotation.load(Ordering::SeqCst) % 2 == 1;
        let size = if turned { format!("{long}x{short}") } else { format!("{short}x{long}") };
        let started = Instant::now();
        let mut command = Command::new("screenrecord");
        command
            .args(["--output-format=h264", "--size", &size, "--bit-rate", rate, "--time-limit", RECORDER_SECONDS, "-"])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        // Even if this process is killed, nothing keeps recording the screen.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        let Ok(child) = command.spawn() else {
            failures += 1;
            std::thread::sleep(Duration::from_millis(500));
            continue;
        };
        if let Ok(mut current) = shared.recorder.lock() {
            *current = Some(child);
        }
        loop {
            std::thread::sleep(Duration::from_millis(40));
            let ended = match shared.recorder.lock() {
                Ok(mut current) => match current.as_mut().map(Child::try_wait) {
                    Some(Ok(None)) => false,
                    _ => {
                        *current = None;
                        true
                    }
                },
                Err(_) => true,
            };
            if ended {
                break;
            }
        }
        failures = if started.elapsed() < Duration::from_millis(900) { failures + 1 } else { 0 };
    }
    if !shared.stopping.load(Ordering::SeqCst) {
        eprintln!("recorder failed");
    }
}

fn stop_recorder(shared: &Shared) {
    if let Ok(mut current) = shared.recorder.lock() {
        if let Some(child) = current.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Something on screen may turn it sideways, and the phone falls asleep by itself while someone is
/// only looking. Checked soon after a command, otherwise rarely.
fn follow(shared: &Shared, start: Instant, keys: &Keys) {
    let mut checked = Instant::now();
    while !shared.stopping.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(500));
        let idle = (start.elapsed().as_millis() as u64).saturating_sub(shared.used.load(Ordering::SeqCst));
        let pause = if idle < 6_000 { 2 } else { 15 };
        if checked.elapsed() < Duration::from_secs(pause) {
            continue;
        }
        checked = Instant::now();
        if !shared.resting.load(Ordering::SeqCst) && !awake() {
            wake(shared, keys);
        }
        if let Some(rotation) = current_rotation() {
            if shared.rotation.swap(rotation, Ordering::SeqCst) != rotation {
                stop_recorder(shared);
            }
        }
    }
}

/// Keys and text keep their order; they never delay a touch.
fn write_keys(commands: mpsc::Receiver<Result<u16, String>>) {
    let mut device = keypad();
    // Android needs a moment to notice the new device.
    std::thread::sleep(Duration::from_millis(400));
    if device.is_none() {
        eprintln!("keypad failed");
    }
    for command in commands {
        match command {
            Ok(code) => press(&mut device, code),
            Err(text) => {
                for part in typed(&text) {
                    let _ = quiet("input", &["text", &part]).status();
                }
            }
        }
    }
    // Closing removes the device; the last key has to be read before that.
    std::thread::sleep(Duration::from_millis(200));
}

pub fn command(arguments: &[String]) -> i32 {
    let width: u32 = arguments.first().and_then(|v| v.parse().ok()).unwrap_or(720);
    let rate = arguments.get(1).filter(|v| v.parse::<u32>().is_ok()).cloned().unwrap_or("4000000".into());
    let Some(mut touch) = Touch::find() else {
        eprintln!("no touchscreen");
        return 1;
    };
    // `input` and `wm` are scripts that need Android's own tools, not Termux's.
    unsafe {
        std::env::set_var("PATH", "/system/bin:/system/xbin");
        std::env::remove_var("LD_PRELOAD");
        std::env::remove_var("LD_LIBRARY_PATH");
        let name = CString::new("cloud-mirror").expect("no zero byte");
        libc::prctl(libc::PR_SET_NAME, name.as_ptr());
    }
    let long = ((f64::from(width) * (touch.height + 1) as f64 / (touch.width + 1) as f64 / 8.0).round() * 8.0) as u32;
    let start = Instant::now();
    let shared = Arc::new(Shared {
        stopping: AtomicBool::new(false),
        resting: AtomicBool::new(false),
        rotation: AtomicU8::new(current_rotation().unwrap_or(0)),
        used: AtomicU64::new(0),
        recorder: Mutex::new(None),
    });
    let was_dark = !awake();
    let (keys, waiting) = mpsc::channel();
    let writer = std::thread::spawn(move || write_keys(waiting));
    let recorder = {
        let shared = shared.clone();
        std::thread::spawn(move || record(&shared, width, long, &rate))
    };
    {
        let (shared, keys) = (shared.clone(), keys.clone());
        std::thread::spawn(move || {
            // The swipe screen may also cover a phone that is awake.
            if was_dark { wake(&shared, &keys) } else { pass_swipe_screen() }
            follow(&shared, start, &keys);
        });
    }
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        shared.used.store(start.elapsed().as_millis() as u64, Ordering::SeqCst);
        shared.resting.store(matches!(line.as_str(), "key power" | "key sleep"), Ordering::SeqCst);
        if let Some(text) = line.strip_prefix("text ") {
            let _ = keys.send(Err(text.to_owned()));
            continue;
        }
        let words: Vec<&str> = line.split(' ').collect();
        match words.as_slice() {
            ["touch", action, finger, x, y] => {
                if let (Ok(finger), Ok(x), Ok(y)) = (finger.parse(), x.parse(), y.parse()) {
                    touch.send(action, finger, x, y, shared.rotation.load(Ordering::SeqCst));
                }
            }
            ["key", name] => {
                if let Some(code) = key(name) {
                    let _ = keys.send(Ok(code));
                }
            }
            _ => {}
        }
    }
    shared.stopping.store(true, Ordering::SeqCst);
    touch.lift();
    stop_recorder(&shared);
    if was_dark {
        let _ = keys.send(key("sleep").ok_or(String::new()));
    }
    drop(keys);
    let _ = writer.join();
    let _ = recorder.join();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touches_follow_the_rotation() {
        let at = |rotation| on_panel(1_000, 2_000, rotation, 1079, 2399);
        assert_eq!(at(0), (107, 479));
        assert_eq!(at(1), (863, 239));
        assert_eq!(at(2), (971, 1919));
        assert_eq!(at(3), (215, 2159));
        assert_eq!(on_panel(-5, 99_999, 0, 1079, 2399), (0, 2399));
    }

    #[test]
    fn asleep_with_the_display_on_is_not_awake() {
        // As the A70 answers while it shows only the clock.
        let dozing = "  getWakefulnessLocked()=Dozing\n  mHalInteractiveModeEnabled=true\nDisplay Power: state=ON\n";
        assert_eq!(awake_in(dozing), Some(false));
        assert_eq!(awake_in("  mWakefulness=Awake\n  mWakefulnessChanging=false\n"), Some(true));
        assert_eq!(awake_in("Display Power: state=ON"), None);
    }

    #[test]
    fn text_keeps_its_spaces() {
        assert_eq!(typed("a b"), ["a%sb"]);
        assert_eq!(typed("100%sure"), ["100%", "sure"]);
        assert_eq!(typed("a\u{7}\nb"), ["ab"]);
        assert!(typed("").is_empty());
    }

    #[test]
    fn events_have_the_size_the_kernel_expects() {
        assert_eq!(events(&[(EV_SYN, 0, 0)]).len(), std::mem::size_of::<libc::input_event>());
        assert_eq!(read_request(0x40 + 0x35, 24), 0x8018_4575);
        assert!(has(&[0, 0b10], 9) && !has(&[0, 0b10], 8) && !has(&[], 0));
        assert_eq!((key("back"), key("a")), (Some(158), None));
    }
}
