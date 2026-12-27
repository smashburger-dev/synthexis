//! Standalone target for headless verification (-r 44100 on this machine).

use nih_plug::nih_export_standalone;
use synthexis::Synthexis;

fn main() {
    if std::env::args().any(|a| a == "--request-camera-permission")
        || synthexis::should_request_camera_permission()
    {
        std::process::exit(synthexis::request_camera_permission_main());
    }
    if std::env::args().any(|a| a == "--camera-relay") {
        std::process::exit(synthexis::camera_relay_main());
    }
    if let Ok(n) = std::env::var("SYNTHEXIS_MEMPROBE") {
        std::process::exit(synthexis::mem_probe(n.parse().unwrap_or(1)));
    }
    if std::env::var_os("SYNTHEXIS_LOADPROBE").is_some() {
        std::process::exit(synthexis::load_probe());
    }
    if let Ok(path) = std::env::var("SYNTHEXIS_BENCH") {
        std::process::exit(synthexis::perception_bench(&path));
    }
    if synthexis::should_run_camera_relay() {
        std::process::exit(synthexis::camera_relay_main());
    }
    nih_export_standalone::<Synthexis>();
}
