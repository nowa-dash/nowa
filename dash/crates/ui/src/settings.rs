use slint::ComponentHandle;
use std::process::Command;

use crate::AppWindow;

pub fn start(ui: &AppWindow) {
    ui.set_app_version(env!("CARGO_PKG_VERSION").into());

    ui.on_shutdown(|| {
        helper("power", "off");
    });
    ui.on_reboot(|| {
        helper("power", "reboot");
    });

    let is_pi = std::path::Path::new("/proc/device-tree/model").exists();
    ui.set_is_pi(is_pi);
    ui.set_dac_enabled(is_pi && helper("dac", "status").is_some_and(|out| out.starts_with("on")));
    let ui_handle = ui.as_weak();
    ui.on_toggle_dac(move || {
        let ui = ui_handle.unwrap();
        let on = !ui.get_dac_enabled();
        if helper("dac", if on { "on" } else { "off" }).is_some() {
            ui.set_dac_enabled(on);
            ui.set_reboot_needed(true);
        }
    });

    let ui_handle = ui.as_weak();
    ui.on_toggle_dark_mode(move || {
        let ui = ui_handle.unwrap();
        ui.set_dark_mode(!ui.get_dark_mode());
        // TODO: store theme in appsettings somewhere
    });
}

/// Runs one of the image's helper scripts (rootfs/usr/local/libexec/nowa/<name>) as root, through the
/// sudo rule for that folder. Returns its output on success; failures are logged.
fn helper(name: &str, arg: &str) -> Option<String> {
    let path = format!("/usr/local/libexec/nowa/{name}");
    let out = Command::new("sudo").args(["-n", &path, arg]).output();
    match out {
        Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).into_owned()),
        Ok(o) => {
            eprintln!(
                "{name} {arg} failed: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            None
        }
        Err(error) => {
            eprintln!("Failed to run {name}: {error}");
            None
        }
    }
}
