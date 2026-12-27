//! Active DAW host detection and user override (FL Studio, Ableton Live,
//! Logic Pro). In `HostPref::Auto` the plugin inspects its host bundle and
//! executable name; standalone runs inspect running DAW processes.

use std::path::Path;

use crate::settings;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Host {
    #[default]
    Fl,
    Ableton,
    Logic,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HostPref {
    #[default]
    Auto,
    Fl,
    Ableton,
    Logic,
}

impl HostPref {
    pub const ALL: [HostPref; 4] = [HostPref::Auto, HostPref::Fl, HostPref::Ableton, HostPref::Logic];

    pub fn code(self) -> &'static str {
        match self {
            HostPref::Auto => "auto",
            HostPref::Fl => "fl",
            HostPref::Ableton => "ableton",
            HostPref::Logic => "logic",
        }
    }

    pub fn from_code(s: &str) -> Option<HostPref> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(HostPref::Auto),
            "fl" | "flstudio" => Some(HostPref::Fl),
            "ableton" | "live" => Some(HostPref::Ableton),
            "logic" | "logicpro" => Some(HostPref::Logic),
            _ => None,
        }
    }

    pub fn resolve(self) -> Option<Host> {
        match self {
            HostPref::Auto => None,
            HostPref::Fl => Some(Host::Fl),
            HostPref::Ableton => Some(Host::Ableton),
            HostPref::Logic => Some(Host::Logic),
        }
    }
}

/// Resolves the active host from the user preference, falling back to
/// automatic host detection when set to `HostPref::Auto`.
pub fn active_host() -> Host {
    settings::store().get().host.resolve().unwrap_or_else(detect_host)
}

/// Detects the DAW hosting this plugin (or running alongside standalone).
pub fn detect_host() -> Host {
    if let Ok(env) = std::env::var("SYNTHEXIS_HOST") {
        if let Some(h) = HostPref::from_code(&env).and_then(HostPref::resolve) {
            return h;
        }
    }
    let bundle_id = main_bundle_id().unwrap_or_default();
    let exe = std::env::current_exe().ok();
    let exe_name = exe
        .as_deref()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if let Some(h) = classify_process(&bundle_id, exe_name) {
        return h;
    }
    // Standalone / test binary: prefer running DAWs when obvious.
    if let Some(h) = detect_running_daw(&bundle_id) {
        return h;
    }
    Host::Fl
}

fn classify_process(bundle_id: &str, exe_name: &str) -> Option<Host> {
    let bid = bundle_id.to_ascii_lowercase();
    let exe = exe_name.to_ascii_lowercase();
    if bid.contains("image-line") || bid.contains("flstudio") || exe == "osxfl" {
        Some(Host::Fl)
    } else if bid.contains("ableton") || exe == "live" {
        Some(Host::Ableton)
    } else if bid.contains("logic") || bid.contains("auhostingservice") || exe.contains("auhostingservice") || exe == "logic pro" {
        Some(Host::Logic)
    } else {
        None
    }
}

#[allow(unsafe_code)]
fn main_bundle_id() -> Option<String> {
    use objc2_foundation::NSBundle;
    NSBundle::mainBundle().bundleIdentifier().map(|s| s.to_string())
}

/// In standalone mode (com.synthexis.app), check running DAWs via
/// LaunchServices `lsappinfo` so we avoid linking `objc2-app-kit`.
fn detect_running_daw(bundle_id: &str) -> Option<Host> {
    if !bundle_id.is_empty() && bundle_id != "com.synthexis.app" && bundle_id != "com.nih-plug.synthexis" {
        return None;
    }
    let out = std::process::Command::new("/usr/bin/lsappinfo")
        .args(["list"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
    if text.contains("com.apple.logic10") {
        Some(Host::Logic)
    } else if text.contains("com.ableton.live") {
        Some(Host::Ableton)
    } else if text.contains("com.image-line.flstudio") {
        Some(Host::Fl)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_pref_round_trip() {
        for p in HostPref::ALL {
            assert_eq!(HostPref::from_code(p.code()), Some(p));
        }
        assert_eq!(HostPref::from_code("live"), Some(HostPref::Ableton));
        assert_eq!(HostPref::from_code("logicpro"), Some(HostPref::Logic));
        assert_eq!(HostPref::from_code("unknown"), None);
    }

    #[test]
    fn classify_process_matches_all_three_daws() {
        assert_eq!(classify_process("com.image-line.flstudio", "OsxFL"), Some(Host::Fl));
        assert_eq!(classify_process("", "OsxFL"), Some(Host::Fl));
        assert_eq!(classify_process("com.ableton.live", "Live"), Some(Host::Ableton));
        assert_eq!(classify_process("", "Live"), Some(Host::Ableton));
        assert_eq!(classify_process("com.apple.logic10", "Logic Pro"), Some(Host::Logic));
        assert_eq!(classify_process("com.apple.audio.AUHostingService.arm64e", "AUHostingServiceXPC_arrow"), Some(Host::Logic));
        assert_eq!(classify_process("com.synthexis.app", "synthexis"), None);
    }

    #[test]
    fn env_override_selects_host() {
        let prev = std::env::var_os("SYNTHEXIS_HOST");
        for (val, want) in [("fl", Host::Fl), ("ableton", Host::Ableton), ("logic", Host::Logic)] {
            std::env::set_var("SYNTHEXIS_HOST", val);
            assert_eq!(detect_host(), want);
        }
        match prev {
            Some(v) => std::env::set_var("SYNTHEXIS_HOST", v),
            None => std::env::remove_var("SYNTHEXIS_HOST"),
        }
    }
}
