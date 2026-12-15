//! Keybinds for muting the microphone and deafening, working in every app, so they
//! reach Hearth while a game has the focus.
//!
//! On Windows a small thread watches the keyboard and never takes a key away: a bind
//! on a plain letter still types that letter everywhere. (A registered system hotkey
//! would swallow the key in every program.) While you type in one of Hearth's own text
//! fields the binds rest. Elsewhere the binds are registered as global hotkeys; when
//! the system refuses one, it still works while Hearth's window is focused.

use std::sync::mpsc::{Receiver, channel};

use eframe::egui::{self, Key};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use serde::{Deserialize, Serialize};

/// A key with its modifiers, saved by egui's key name (`"M"`, `"F9"`).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Bind {
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub alt: bool,
    pub key: String,
}

impl Bind {
    pub fn new(ctrl: bool, shift: bool, alt: bool, key: Key) -> Self {
        Self {
            ctrl,
            shift,
            alt,
            key: key.name().to_string(),
        }
    }

    /// The bind as it reads on a keycap: `Ctrl + Shift + M`.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        parts.push(&self.key);
        parts.join(" + ")
    }

    fn hotkey(&self) -> Option<HotKey> {
        let code = code_for(Key::from_name(&self.key)?)?;
        let mut mods = Modifiers::empty();
        mods.set(Modifiers::CONTROL, self.ctrl);
        mods.set(Modifiers::SHIFT, self.shift);
        mods.set(Modifiers::ALT, self.alt);
        Some(HotKey::new((!mods.is_empty()).then_some(mods), code))
    }

    /// True when this bind was pressed in Hearth's own window this frame.
    fn pressed_in(&self, ctx: &egui::Context) -> bool {
        let Some(key) = Key::from_name(&self.key) else {
            return false;
        };
        ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(e, egui::Event::Key { key: k, pressed: true, repeat: false, modifiers, .. }
                    if *k == key
                        && modifiers.ctrl == self.ctrl
                        && modifiers.shift == self.shift
                        && modifiers.alt == self.alt)
            })
        })
    }
}

/// Which of the two actions a bind runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Mute,
    Deafen,
}

/// The registered binds and their state.
pub struct Hotkeys {
    manager: Option<GlobalHotKeyManager>,
    #[cfg(windows)]
    watched: watch::Binds,
    #[cfg(windows)]
    pressed: Receiver<Action>,
    rx: Receiver<GlobalHotKeyEvent>,
    /// (action, bind, its global hotkey when the system accepted it)
    active: Vec<(Action, Bind, Option<HotKey>)>,
    /// Set while the settings screen waits for a new combination: binds do nothing then.
    pub paused: bool,
}

impl Hotkeys {
    /// Must run on the thread with the window's event loop (eframe's main thread).
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let repaint = ctx.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            let _ = tx.send(e);
            repaint.request_repaint();
        }));
        #[cfg(windows)]
        let (watched, pressed) = {
            let watched = watch::Binds::default();
            let (tx, rx) = channel();
            watch::start(watched.clone(), tx, ctx.clone());
            (watched, rx)
        };
        Self {
            // Windows uses the watcher instead, which leaves keys to other programs.
            manager: if cfg!(windows) {
                None
            } else {
                GlobalHotKeyManager::new().ok()
            },
            #[cfg(windows)]
            watched,
            #[cfg(windows)]
            pressed,
            rx,
            active: Vec::new(),
            paused: false,
        }
    }

    /// Registers the binds from the settings, replacing the ones before. Returns the
    /// labels of binds the system refused, which then only work inside Hearth.
    pub fn apply(&mut self, mute: Option<&Bind>, deafen: Option<&Bind>) -> Vec<String> {
        if let Some(m) = &self.manager {
            for (_, _, hk) in self.active.drain(..) {
                if let Some(hk) = hk {
                    let _ = m.unregister(hk);
                }
            }
        }
        self.active.clear();
        let mut refused = Vec::new();
        #[cfg(windows)]
        {
            let mut list = Vec::new();
            for (action, bind) in [(Action::Mute, mute), (Action::Deafen, deafen)] {
                let Some(bind) = bind else { continue };
                match Key::from_name(&bind.key).and_then(watch::vk_for) {
                    Some(vk) => list.push((action, vk, bind.ctrl, bind.shift, bind.alt)),
                    None => refused.push(bind.label()),
                }
                self.active.push((action, bind.clone(), None));
            }
            *self.watched.lock().unwrap() = list;
            return refused;
        }
        #[allow(unreachable_code)]
        for (action, bind) in [(Action::Mute, mute), (Action::Deafen, deafen)] {
            let Some(bind) = bind else { continue };
            let global = match (&self.manager, bind.hotkey()) {
                (Some(m), Some(hk)) if m.register(hk).is_ok() => Some(hk),
                _ => {
                    refused.push(bind.label());
                    None
                }
            };
            self.active.push((action, bind.clone(), global));
        }
        refused
    }

    /// The actions pressed since the last frame.
    pub fn poll(&mut self, ctx: &egui::Context) -> Vec<Action> {
        let mut out = Vec::new();
        #[cfg(windows)]
        {
            while let Ok(a) = self.pressed.try_recv() {
                out.push(a);
            }
            // Typing in Hearth's own fields: the letter is text, not a bind.
            if ctx.input(|i| i.focused) && ctx.wants_keyboard_input() {
                out.clear();
            }
            if self.paused {
                out.clear();
            }
            return out;
        }
        #[allow(unreachable_code)]
        while let Ok(e) = self.rx.try_recv() {
            if e.state != HotKeyState::Pressed {
                continue;
            }
            if let Some((a, _, _)) = self
                .active
                .iter()
                .find(|(_, _, hk)| hk.is_some_and(|h| h.id() == e.id))
            {
                out.push(*a);
            }
        }
        // Binds the system refused still work while Hearth has the focus.
        for (a, bind, hk) in &self.active {
            if hk.is_none() && bind.pressed_in(ctx) {
                out.push(*a);
            }
        }
        if self.paused {
            out.clear();
        }
        out
    }
}

/// The physical key for an egui key, for the keys a bind can use.
fn code_for(key: Key) -> Option<Code> {
    use Key as K;
    Some(match key {
        K::A => Code::KeyA,
        K::B => Code::KeyB,
        K::C => Code::KeyC,
        K::D => Code::KeyD,
        K::E => Code::KeyE,
        K::F => Code::KeyF,
        K::G => Code::KeyG,
        K::H => Code::KeyH,
        K::I => Code::KeyI,
        K::J => Code::KeyJ,
        K::K => Code::KeyK,
        K::L => Code::KeyL,
        K::M => Code::KeyM,
        K::N => Code::KeyN,
        K::O => Code::KeyO,
        K::P => Code::KeyP,
        K::Q => Code::KeyQ,
        K::R => Code::KeyR,
        K::S => Code::KeyS,
        K::T => Code::KeyT,
        K::U => Code::KeyU,
        K::V => Code::KeyV,
        K::W => Code::KeyW,
        K::X => Code::KeyX,
        K::Y => Code::KeyY,
        K::Z => Code::KeyZ,
        K::Num0 => Code::Digit0,
        K::Num1 => Code::Digit1,
        K::Num2 => Code::Digit2,
        K::Num3 => Code::Digit3,
        K::Num4 => Code::Digit4,
        K::Num5 => Code::Digit5,
        K::Num6 => Code::Digit6,
        K::Num7 => Code::Digit7,
        K::Num8 => Code::Digit8,
        K::Num9 => Code::Digit9,
        K::F1 => Code::F1,
        K::F2 => Code::F2,
        K::F3 => Code::F3,
        K::F4 => Code::F4,
        K::F5 => Code::F5,
        K::F6 => Code::F6,
        K::F7 => Code::F7,
        K::F8 => Code::F8,
        K::F9 => Code::F9,
        K::F10 => Code::F10,
        K::F11 => Code::F11,
        K::F12 => Code::F12,
        K::F13 => Code::F13,
        K::F14 => Code::F14,
        K::F15 => Code::F15,
        K::F16 => Code::F16,
        K::F17 => Code::F17,
        K::F18 => Code::F18,
        K::F19 => Code::F19,
        K::F20 => Code::F20,
        K::F21 => Code::F21,
        K::F22 => Code::F22,
        K::F23 => Code::F23,
        K::F24 => Code::F24,
        K::Space => Code::Space,
        K::Insert => Code::Insert,
        K::Delete => Code::Delete,
        K::Home => Code::Home,
        K::End => Code::End,
        K::PageUp => Code::PageUp,
        K::PageDown => Code::PageDown,
        K::ArrowUp => Code::ArrowUp,
        K::ArrowDown => Code::ArrowDown,
        K::ArrowLeft => Code::ArrowLeft,
        K::ArrowRight => Code::ArrowRight,
        K::Minus => Code::Minus,
        K::Equals => Code::Equal,
        K::Backtick => Code::Backquote,
        K::OpenBracket => Code::BracketLeft,
        K::CloseBracket => Code::BracketRight,
        K::Backslash => Code::Backslash,
        K::Semicolon => Code::Semicolon,
        K::Quote => Code::Quote,
        K::Comma => Code::Comma,
        K::Period => Code::Period,
        K::Slash => Code::Slash,
        _ => return None,
    })
}

/// True for keys a bind can use (so the settings screen ignores the rest).
pub fn bindable(key: Key) -> bool {
    code_for(key).is_some()
}

#[cfg(windows)]
mod watch {
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use eframe::egui::{self, Key};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    use super::Action;

    /// (action, virtual-key code, ctrl, shift, alt)
    pub type Binds = Arc<Mutex<Vec<(Action, i32, bool, bool, bool)>>>;

    /// (held now, pressed since the last look)
    fn key(vk: i32) -> (bool, bool) {
        // SAFETY: GetAsyncKeyState only reads the keyboard state; any key code is valid.
        let s = unsafe { GetAsyncKeyState(vk) } as u16;
        (s & 0x8000 != 0, s & 1 != 0)
    }

    /// Looks at the keyboard every 10 ms and reports each bind once per press. It only
    /// reads key state, so every key still reaches the program that has the focus.
    pub fn start(binds: Binds, tx: Sender<Action>, ctx: egui::Context) {
        let _ = std::thread::Builder::new()
            .name("hearth-keys".into())
            .spawn(move || {
                let mut last = Vec::new();
                let mut held: Vec<bool> = Vec::new();
                loop {
                    std::thread::sleep(Duration::from_millis(10));
                    let list = binds.lock().unwrap().clone();
                    let (ctrl, shift, alt) = (key(0x11).0, key(0x10).0, key(0x12).0);
                    let now: Vec<(bool, bool)> = list
                        .iter()
                        .map(|&(_, vk, c, s, a)| {
                            let (down, tapped) = key(vk);
                            let mods = ctrl == c && shift == s && alt == a;
                            (down && mods, tapped && mods)
                        })
                        .collect();
                    // New binds start from the keys as they are, so changing a bind
                    // never fires it.
                    if list != last {
                        last = list;
                        held = now.iter().map(|n| n.0).collect();
                        continue;
                    }
                    for (i, &(action, ..)) in last.iter().enumerate() {
                        let (down, tapped) = now[i];
                        // A press that began and ended between two looks still counts.
                        if (down || tapped) && !held[i] {
                            if tx.send(action).is_err() {
                                return;
                            }
                            ctx.request_repaint();
                        }
                    }
                    held = now.iter().map(|n| n.0).collect();
                }
            });
    }

    /// The Windows virtual-key code for an egui key.
    pub fn vk_for(key: Key) -> Option<i32> {
        use Key as K;
        let name = key.name();
        if name.len() == 1 {
            let c = name.as_bytes()[0];
            if c.is_ascii_uppercase() || c.is_ascii_digit() {
                return Some(c as i32);
            }
        }
        Some(match key {
            K::F1 => 0x70,
            K::F2 => 0x71,
            K::F3 => 0x72,
            K::F4 => 0x73,
            K::F5 => 0x74,
            K::F6 => 0x75,
            K::F7 => 0x76,
            K::F8 => 0x77,
            K::F9 => 0x78,
            K::F10 => 0x79,
            K::F11 => 0x7A,
            K::F12 => 0x7B,
            K::F13 => 0x7C,
            K::F14 => 0x7D,
            K::F15 => 0x7E,
            K::F16 => 0x7F,
            K::F17 => 0x80,
            K::F18 => 0x81,
            K::F19 => 0x82,
            K::F20 => 0x83,
            K::F21 => 0x84,
            K::F22 => 0x85,
            K::F23 => 0x86,
            K::F24 => 0x87,
            K::Space => 0x20,
            K::PageUp => 0x21,
            K::PageDown => 0x22,
            K::End => 0x23,
            K::Home => 0x24,
            K::ArrowLeft => 0x25,
            K::ArrowUp => 0x26,
            K::ArrowRight => 0x27,
            K::ArrowDown => 0x28,
            K::Insert => 0x2D,
            K::Delete => 0x2E,
            K::Semicolon => 0xBA,
            K::Equals => 0xBB,
            K::Comma => 0xBC,
            K::Minus => 0xBD,
            K::Period => 0xBE,
            K::Slash => 0xBF,
            K::Backtick => 0xC0,
            K::OpenBracket => 0xDB,
            K::Backslash => 0xDC,
            K::CloseBracket => 0xDD,
            K::Quote => 0xDE,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_round_trip() {
        let b = Bind::new(true, true, false, Key::M);
        assert_eq!(b.label(), "Ctrl + Shift + M");
        assert!(b.hotkey().is_some());
        let json = serde_json::to_string(&b).unwrap();
        assert_eq!(serde_json::from_str::<Bind>(&json).unwrap(), b);
        assert_eq!(Bind::new(false, false, false, Key::F9).label(), "F9");
        assert!(!bindable(Key::Escape));
        #[cfg(windows)]
        {
            assert_eq!(watch::vk_for(Key::K), Some(0x4B));
            assert_eq!(watch::vk_for(Key::Num7), Some(0x37));
            assert_eq!(watch::vk_for(Key::F9), Some(0x78));
        }
    }
}
