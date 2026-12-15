//! Settings saved in %APPDATA%\Hearth\config\config.json.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::hotkeys::Bind;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub last_server: String,
    pub last_username: String,
    /// Session token per server address (`host:port`).
    pub tokens: HashMap<String, String>,
    /// Pinned certificate fingerprint per server address.
    pub known_hosts: HashMap<String, String>,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    /// Voice activity threshold in dBFS.
    pub vad_db: f32,
    /// Output volume, 1.0 = 100 %.
    pub output_volume: f32,
    pub show_members: bool,
    /// Reopen maximized if the window was maximized when last used.
    pub maximized: bool,
    /// Keybind that mutes or unmutes the microphone, in every app.
    pub bind_mute: Option<Bind>,
    /// Keybind that deafens or undeafens, in every app.
    pub bind_deafen: Option<Bind>,
    /// How loud each person plays, keyed by `server/user id`.
    pub peers: HashMap<String, PeerAudio>,
    /// The desktop shortcut was made once on the first start; never again unasked.
    pub shortcut_made: bool,
}

/// One person's playback, as only this user hears it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct PeerAudio {
    /// 1.0 = as sent, up to 2.0.
    pub volume: f32,
    pub muted: bool,
}

impl Default for PeerAudio {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
        }
    }
}

impl PeerAudio {
    pub fn gain(self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            last_server: String::new(),
            last_username: String::new(),
            tokens: HashMap::new(),
            known_hosts: HashMap::new(),
            input_device: None,
            output_device: None,
            vad_db: -45.0,
            output_volume: 1.0,
            show_members: true,
            maximized: false,
            bind_mute: Some(Bind::new(true, true, false, eframe::egui::Key::M)),
            bind_deafen: Some(Bind::new(true, true, false, eframe::egui::Key::D)),
            peers: HashMap::new(),
            shortcut_made: false,
        }
    }
}

/// `HEARTH_PROFILE=name` keeps a separate config, so two accounts can run side by side.
fn path() -> Option<PathBuf> {
    let file = match std::env::var("HEARTH_PROFILE") {
        Ok(p)
            if !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') =>
        {
            format!("config-{p}.json")
        }
        _ => "config.json".to_string(),
    };
    directories::ProjectDirs::from("", "", "Hearth").map(|d| d.config_dir().join(file))
}

impl Config {
    pub fn load() -> Self {
        path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(p) = path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
    }
}

/// The public server this build connects to unless the user picks another one, set
/// when building: `HEARTH_DEFAULT_SERVER=chat.example.com cargo build --release`.
/// Without it the sign-in screen asks for an address.
pub fn default_server() -> Option<&'static str> {
    option_env!("HEARTH_DEFAULT_SERVER")
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Normalizes user input like `example.com` or `1.2.3.4:7310` to `host:port`.
pub fn normalize_server(input: &str) -> Option<(String, String, u16)> {
    let s = input
        .trim()
        .trim_start_matches("hearth://")
        .trim_end_matches('/');
    if s.is_empty() {
        return None;
    }
    let (host, port) = if let Some(rest) = s.strip_prefix('[') {
        // [ipv6]:port
        let (h, p) = rest.split_once(']')?;
        let port = p
            .strip_prefix(':')
            .map(|p| p.parse().ok())
            .unwrap_or(Some(hearth_proto::DEFAULT_PORT))?;
        (h.to_string(), port)
    } else if s.matches(':').count() == 1 {
        let (h, p) = s.split_once(':')?;
        (h.to_string(), p.parse().ok()?)
    } else {
        (s.to_string(), hearth_proto::DEFAULT_PORT)
    };
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    let key = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    Some((key, host, port))
}

#[cfg(test)]
mod tests {
    use super::normalize_server;

    #[test]
    fn server_addresses() {
        assert_eq!(
            normalize_server("example.com").unwrap().0,
            "example.com:7310"
        );
        assert_eq!(
            normalize_server(" 10.0.0.2:9000 ").unwrap().0,
            "10.0.0.2:9000"
        );
        assert_eq!(normalize_server("[::1]").unwrap().0, "[::1]:7310");
        assert!(normalize_server("").is_none());
        assert!(normalize_server("host:notaport").is_none());
    }
}
