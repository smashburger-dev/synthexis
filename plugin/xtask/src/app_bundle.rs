//! Sets `synthexis.app`'s Info.plist (`com.synthexis.app`, version from
//! `synthexis/Cargo.toml`, and `NSCameraUsageDescription`) and signs it
//! ad hoc so the camera relay helper can request camera permission on
//! behalf of Logic Pro (whose AU hosting service declares none).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{bail, Context, Result};

const NAME: &str = "synthexis";

pub fn patch() -> Result<()> {
    let bundled = target_dir().join("bundled");
    let app = bundled.join(format!("{NAME}.app"));
    if !app.is_dir() {
        return Ok(());
    }
    let version = crate_version()?;
    let plist = info_plist(&version);
    fs::write(app.join("Contents/Info.plist"), plist).context("could not write synthexis.app Info.plist")?;
    let signed = Command::new("codesign")
        .args(["--force", "--deep", "--sign", "-"])
        .arg(&app)
        .status()
        .context("could not run codesign on synthexis.app")?;
    if !signed.success() {
        bail!("codesign failed for {}", app.display());
    }
    eprintln!("Patched and signed app bundle at '{}' (v{version}, NSCameraUsageDescription set)", app.display());
    Ok(())
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| PathBuf::from("target"), PathBuf::from)
}

fn crate_version() -> Result<String> {
    let toml = fs::read_to_string("synthexis/Cargo.toml").context("could not read synthexis/Cargo.toml")?;
    toml.lines()
        .find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"'))
        .map(str::to_string)
        .context("no version in synthexis/Cargo.toml")
}

fn info_plist(version: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>English</string>
  <key>CFBundleDisplayName</key><string>{NAME}</string>
  <key>CFBundleExecutable</key><string>{NAME}</string>
  <key>CFBundleIdentifier</key><string>com.synthexis.app</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>{NAME}</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>{version}</string>
  <key>CFBundleSignature</key><string>????</string>
  <key>CFBundleVersion</key><string>{version}</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSCameraUsageDescription</key><string>synthexis uses the built-in camera to track hands, fingers, face and head for DAW control. All frames stay on this Mac.</string>
</dict>
</plist>
"#
    )
}
