//! The app on a desktop, for quick UI work.

fn main() -> eframe::Result<()> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("APPDATA")).unwrap_or_default();
    let data = std::path::Path::new(&home).join(".config/star-panel-mfd");
    if let Err(e) = std::fs::create_dir_all(&data) {
        eprintln!("star-panel-mfd: {}: {e}", data.display());
    }
    mfd_app::run(eframe::NativeOptions::default(), data)
}
