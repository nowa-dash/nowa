use slint::ComponentHandle;
use std::error::Error;

slint::include_modules!();

// musl's allocator is slow, and the video path allocates every frame
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod aa;
mod bluetooth;
mod music;
mod prefs;
mod settings;

fn main() -> Result<(), Box<dyn Error>> {
    let ui = AppWindow::new()?;
    aa::start(&ui);
    let phone = bluetooth::start(&ui);
    music::start(&ui, phone);
    settings::start(&ui);
    ui.run()?;
    Ok(())
}
