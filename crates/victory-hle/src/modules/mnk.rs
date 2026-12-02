use super::{
    A, B, DOWN, LEFT, LEFT_SHOULDER, LEFT_STICK, MENU, PadState, RIGHT, RIGHT_SHOULDER,
    RIGHT_STICK, UP, VIEW, X, Y,
};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    UI::{Input::KeyboardAndMouse::GetAsyncKeyState, WindowsAndMessaging as wm},
};

const BUTTONS: &[(&str, u32)] = &[
    ("A", A),
    ("B", B),
    ("X", X),
    ("Y", Y),
    ("LB", LEFT_SHOULDER),
    ("RB", RIGHT_SHOULDER),
    ("LS", LEFT_STICK),
    ("RS", RIGHT_STICK),
    ("Menu", MENU),
    ("View", VIEW),
    ("DpadUp", UP),
    ("DpadDown", DOWN),
    ("DpadLeft", LEFT),
    ("DpadRight", RIGHT),
];
const AXES: [&str; 6] = ["LT", "RT", "MoveLeft", "MoveRight", "MoveDown", "MoveUp"];

struct Bindings {
    buttons: Vec<(u8, u32)>,
    axes: [Vec<u8>; 6],
    sensitivity: f32,
    sprint_toggle: Option<u8>,
    drive_toggle: Option<u8>,
    drive_axes: [Option<Vec<u8>>; 2],
    drive_buttons: [Option<Vec<u8>>; 3],
}

fn key(name: &str) -> Option<u8> {
    let name = name.trim().to_ascii_uppercase();
    if name.len() == 1 && name.as_bytes()[0].is_ascii_alphanumeric() {
        return Some(name.as_bytes()[0]);
    }
    if let Some(hex) = name.strip_prefix("0X") {
        return u8::from_str_radix(hex, 16)
            .ok()
            .filter(|v| *v > 0 && *v < 255);
    }
    Some(match name.as_str() {
        "MOUSE1" => 1,
        "MOUSE2" => 2,
        "MOUSE3" => 4,
        "MOUSE4" => 5,
        "MOUSE5" => 6,
        "BACKSPACE" => 8,
        "TAB" => 9,
        "ENTER" => 13,
        "SHIFT" => 16,
        "CTRL" => 17,
        "ALT" => 18,
        "ESC" => 27,
        "SPACE" => 32,
        "LEFT" => 37,
        "UP" => 38,
        "RIGHT" => 39,
        "DOWN" => 40,
        "F6" => 0x75,
        _ => return None,
    })
}

fn parse(file: &str) -> Result<Bindings, String> {
    let mut b = Bindings {
        buttons: Vec::new(),
        axes: Default::default(),
        sensitivity: 0.045,
        sprint_toggle: None,
        drive_toggle: None,
        drive_axes: Default::default(),
        drive_buttons: Default::default(),
    };
    for (i, line) in file.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let err = || format!("Invalid binding on line {}: {}", i + 1, line);
        let (out, input) = line.split_once('=').ok_or_else(err)?;
        let out = out.trim();
        if out.eq_ignore_ascii_case("Sensitivity") {
            b.sensitivity = input
                .trim()
                .parse::<f32>()
                .ok()
                .filter(|s| s.is_finite() && *s > 0.0)
                .ok_or_else(err)?;
            continue;
        }
        let keys = input
            .split(',')
            .map(|k| key(k).ok_or_else(err))
            .collect::<Result<Vec<_>, _>>()?;
        let drive = match out.to_ascii_uppercase().as_str() {
            "DRIVETOGGLE" | "SPRINTTOGGLE" => {
                let [toggle] = keys.as_slice() else {
                    return Err(err());
                };
                if out.eq_ignore_ascii_case("SprintToggle") {
                    b.sprint_toggle = Some(*toggle);
                } else {
                    b.drive_toggle = Some(*toggle);
                }
                continue;
            }
            "DRIVELT" => Some(&mut b.drive_axes[0]),
            "DRIVERT" => Some(&mut b.drive_axes[1]),
            "DRIVEX" => Some(&mut b.drive_buttons[0]),
            "DRIVERB" => Some(&mut b.drive_buttons[1]),
            "DRIVEA" => Some(&mut b.drive_buttons[2]),
            _ => None,
        };
        if let Some(setting) = drive {
            *setting = Some(keys);
            continue;
        }
        if let Some((_, bit)) = BUTTONS
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(out))
        {
            b.buttons.extend(keys.into_iter().map(|k| (k, *bit)));
        } else {
            let index = AXES
                .iter()
                .position(|s| s.eq_ignore_ascii_case(out))
                .ok_or_else(err)?;
            b.axes[index].extend(keys);
        }
    }
    Ok(b)
}

impl Bindings {
    fn controls(&self, driving: bool, rdr_focus: bool, held: impl Fn(u8) -> bool) -> (u32, [f32; 6]) {
        let focused = rdr_focus && !driving && held(2);
        // Keep the focus shortcuts from also sending their regular gamepad inputs.
        let regular = |vk| held(vk) && self.sprint_toggle != Some(vk)
            && !(focused && matches!(vk, b'R' | b'F' | b'E'));
        let pressed = |keys: &[u8]| keys.iter().copied().any(regular);
        let mut axes = self.axes.each_ref().map(|keys| u8::from(pressed(keys)) as f32);
        let mut buttons = self
            .buttons
            .iter()
            .filter(|(vk, _)| regular(*vk))
            .fold(0, |v, (_, bit)| v | bit);
        if driving {
            for (axis, keys) in axes.iter_mut().zip(&self.drive_axes) {
                if let Some(keys) = keys {
                    *axis = u8::from(pressed(keys)) as f32;
                }
            }
            // Car steering uses the horizontal stick axis.
            axes[4..].fill(0.0);
            for (button, keys) in [X, RIGHT_SHOULDER, A].into_iter().zip(&self.drive_buttons) {
                if let Some(keys) = keys {
                    buttons &= !button;
                    if pressed(keys) {
                        buttons |= button;
                    }
                }
            }
        }
        if focused {
            if held(b'R') {
                buttons |= A;
            }
            if held(b'F') {
                buttons |= X;
            }
            if held(b'E') {
                axes[1] = 1.0;
            }
        }
        (buttons, axes)
    }
}

fn load() -> Option<Bindings> {
    let file = std::env::var_os("VICTORY_MNK_BINDINGS")?;
    match std::fs::read_to_string(file)
        .map_err(|e| e.to_string())
        .and_then(|s| parse(&s))
    {
        Ok(b) => Some(b),
        Err(e) => {
            eprintln!("Mouse and keyboard disabled: {e}");
            None
        }
    }
}

/// The bindings, read again each time F1's KEY BINDINGS wrote the file
/// (`victory_gpu::MNK_BINDINGS_CHANGED`); a file that no longer reads keeps the last ones.
fn config() -> Option<Arc<Bindings>> {
    static CONFIG: Mutex<(u32, Option<Option<Arc<Bindings>>>)> = Mutex::new((0, None));
    let changed = victory_gpu::MNK_BINDINGS_CHANGED.load(Relaxed);
    let mut c = CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    match &c.1 {
        None => *c = (changed, Some(load().map(Arc::new))),
        Some(Some(_)) if c.0 != changed => {
            c.0 = changed;
            if let Some(b) = load() {
                c.1 = Some(Some(Arc::new(b)));
            }
        }
        _ => {}
    }
    c.1.clone().flatten()
}

pub(crate) fn enabled() -> bool {
    config().is_some()
}

#[derive(Default)]
struct Mouse {
    window: usize,
    velocity: [f32; 2],
    stick: [f32; 2],
    last: Option<Instant>,
    last_motion: Option<Instant>,
    centered: bool,
    driving: bool,
    toggle_held: bool,
    sprint_held: bool,
    sprinting: bool,
}
fn mouse() -> std::sync::MutexGuard<'static, Mouse> {
    static STATE: OnceLock<Mutex<Mouse>> = OnceLock::new();
    STATE.get_or_init(Default::default).lock().unwrap()
}

// Sample cursor displacement on the input polling thread, independently of frame delivery.
fn recenter(hwnd: HWND) -> Option<[i32; 2]> {
    let mut rect = RECT::default();
    let mut cursor = POINT::default();
    unsafe {
        if wm::GetClientRect(hwnd, &mut rect) == 0 || rect.right <= 0 || rect.bottom <= 0 {
            return None;
        }
        let mut center = POINT {
            x: rect.right / 2,
            y: rect.bottom / 2,
        };
        if windows_sys::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut center) == 0
            || wm::GetCursorPos(&mut cursor) == 0
            || wm::GetForegroundWindow() != hwnd
        {
            return None;
        }
        let delta = [cursor.x - center.x, cursor.y - center.y];
        if delta != [0, 0] && wm::SetCursorPos(center.x, center.y) == 0 {
            return None;
        }
        Some(delta)
    }
}

impl Mouse {
    fn update_sprint(&mut self, held: bool, active: bool) {
        if !active {
            self.sprinting = false;
        } else if held && !self.sprint_held {
            self.sprinting = !self.sprinting;
        }
        self.sprint_held = held;
    }

    fn update_look(&mut self, delta: [i32; 2], now: Instant, elapsed: Duration, sensitivity: f32) {
        if delta != [0, 0] {
            self.last_motion = Some(now);
        }
        if self
            .last_motion
            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(40))
        {
            self.velocity = [0.0; 2];
            self.stick = [0.0; 2];
            return;
        }
        let seconds = elapsed.as_secs_f32();
        let weight = 1.0 - (-seconds / 0.020).exp();
        // Filter velocity before limiting it. Clamping bursts first loses motion at low FPS.
        for (v, d) in self
            .velocity
            .iter_mut()
            .zip([delta[0] as f32, -(delta[1] as f32)])
        {
            let target = d * sensitivity * 0.008 / seconds;
            *v += weight * (target - *v);
        }
        let length = self.velocity[0].hypot(self.velocity[1]);
        if length <= 0.001 {
            self.stick = [0.0; 2];
        } else {
            // Map small movements beyond the controller dead zone, retaining direction.
            let gain = (0.24 + 0.76 * length.min(1.0)) / length;
            self.stick = self.velocity.map(|v| v * gain);
        }
    }
}
pub(super) fn sample() -> Option<PadState> {
    let b = config()?;
    let mut m = mouse();
    let held = |vk: u8| (unsafe { GetAsyncKeyState(vk.into()) }) < 0;
    let toggle_held = b.drive_toggle.is_some_and(held);
    let sprint_held = b.sprint_toggle.is_some_and(held);
    // F1 open: the mouse is left free and no key reaches the game.
    if victory_gpu::SETTINGS_MENU_OPEN.load(Relaxed) {
        *m = Mouse { driving: m.driving, toggle_held, sprint_held, ..Default::default() };
        return Some(PadState::default());
    }
    let hwnd = unsafe { wm::GetForegroundWindow() };
    let mut pid = 0;
    unsafe { wm::GetWindowThreadProcessId(hwnd, &mut pid) };
    if hwnd.is_null() || pid != std::process::id() {
        *m = Mouse { driving: m.driving, toggle_held, sprint_held, ..Default::default() };
        return Some(PadState::default());
    }
    if m.window != hwnd as usize {
        *m = Mouse {
            window: hwnd as usize,
            driving: m.driving,
            toggle_held,
            sprint_held,
            ..Default::default()
        };
    }
    if toggle_held && !m.toggle_held {
        m.driving = !m.driving;
        tracing::info!(driving = m.driving, "PC vehicle controls toggled");
    }
    m.toggle_held = toggle_held;
    let now = Instant::now();
    let elapsed = m
        .last
        .map_or(Duration::from_millis(8), |last| now.duration_since(last));
    if elapsed >= Duration::from_millis(8) {
        let displacement = recenter(hwnd);
        let delta = if m.centered {
            displacement.unwrap_or_default()
        } else {
            [0, 0]
        };
        m.centered = displacement.is_some();
        m.update_look(delta, now, elapsed, b.sensitivity);
        m.last = Some(now);
    }
    static RDR_FOCUS: OnceLock<bool> = OnceLock::new();
    let rdr_focus =
        *RDR_FOCUS.get_or_init(|| std::env::var_os("VICTORY_MNK_RDR").is_some_and(|v| v == "1"));
    let driving = m.driving && b.drive_toggle.is_some();
    m.update_sprint(sprint_held, !driving && b.sprint_toggle.is_some());
    let (mut buttons, axes) = b.controls(driving, rdr_focus, held);
    if m.sprinting && axes[2..].iter().any(|&axis| axis > 0.0) {
        buttons |= LEFT_STICK;
    }
    Some(PadState {
        buttons,
        left_trigger: axes[0],
        right_trigger: axes[1],
        left_x: axes[3] - axes[2],
        left_y: axes[5] - axes[4],
        right_x: m.stick[0],
        right_y: m.stick[1],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn continuous_motion_and_release() {
        let mut m = Mouse::default();
        let start = Instant::now();
        let dt = Duration::from_millis(8);
        m.update_look([1, 0], start, dt, 0.135);
        assert!(m.stick[0] > 0.24);
        for i in 1..12 {
            m.update_look([20, -20], start + dt * i, dt, 0.135);
        }
        assert!((m.stick[0] - m.stick[1]).abs() < 0.001);
        assert!((m.stick[0].hypot(m.stick[1]) - 1.0).abs() < 0.001);
        m.update_look([0, 0], start + dt * 12, dt, 0.135);
        assert!(m.stick[0] > 0.0);
        m.update_look([0, 0], start + dt * 17, dt, 0.135);
        assert_eq!(m.stick, [0.0; 2]);
    }

    #[test]
    fn rdr_focus_replaces_only_the_three_shortcuts_while_on_foot() {
        let b = parse(include_str!("../../../../bindings.ini")).unwrap();
        for (vk, expected_button) in [(b'R', A), (b'F', X), (b'E', 0)] {
            let (buttons, axes) = b.controls(false, true, |key| key == 2 || key == vk);
            assert_eq!(buttons, expected_button);
            assert_eq!(axes[..2], [1.0, u8::from(vk == b'E') as f32]);
        }
        assert_eq!(b.controls(false, true, |key| key == b'F').0, Y);
        assert_eq!(b.controls(false, false, |key| key == 2 || key == b'F').0, Y);
        assert_eq!(b.controls(true, true, |key| key == 2 || key == b'F').0, Y);
    }

    #[test]
    fn shift_toggles_sprint_once_per_press() {
        let b = parse(include_str!("../../../../bindings.ini")).unwrap();
        assert_eq!(b.sprint_toggle, Some(16));
        assert_eq!(b.controls(false, false, |key| key == 16).0, 0);

        let mut mouse = Mouse::default();
        for (held, expected) in [(true, true), (true, true), (false, true), (true, false)] {
            mouse.update_sprint(held, true);
            assert_eq!(mouse.sprinting, expected);
        }
        mouse.update_sprint(false, true);
        mouse.update_sprint(true, true);
        mouse.update_sprint(true, false);
        assert!(!mouse.sprinting);
    }

    #[test]
    fn shipped_profile_maps_triggers_and_vehicle() {
        let b = parse(include_str!("../../../../bindings.ini")).unwrap();
        assert_eq!(b.axes[1], [1, b'C']);
        assert_eq!(b.axes[0], [2, b'Z']);
        assert!(b.buttons.contains(&(b'F', Y)));
        assert_eq!(b.drive_toggle, Some(0x75));
        let pressed = |key| [b'W', b'A', 32].contains(&key);
        let (buttons, axes) = b.controls(false, false, pressed);
        assert_eq!(buttons, A);
        assert_eq!(axes, [0.0, 0.0, 1.0, 0.0, 0.0, 1.0]);
        let (buttons, axes) = b.controls(true, false, pressed);
        assert_eq!(buttons, A);
        assert_eq!(axes, [0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
        let (_, axes) = b.controls(true, false, |key| key == b'C');
        assert_eq!(axes, [0.0, 1.0, 0.0, 0.0, 0.0, 0.0]);
        let (_, axes) = b.controls(true, false, |key| key == b'Z');
        assert_eq!(axes, [1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert!(parse("RT=NotAKey").is_err());
        assert!(parse("DriveToggle=F6,F").is_err());
        assert!(parse("DriveUnknown=F6").is_err());
    }
}
