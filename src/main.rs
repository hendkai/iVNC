mod app;
mod discovery;
mod rfb;

#[cfg(target_os = "windows")]
const APP_ICON: &[u8] = include_bytes!("../assets/ivnc-windows.png");
#[cfg(not(target_os = "windows"))]
const APP_ICON: &[u8] = include_bytes!("../assets/ivnc-icon.png");

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(APP_ICON)
        .expect("embedded iVNC icon must be a valid PNG");
    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("iVNC")
            .with_icon(icon)
            .with_inner_size([1200.0, 780.0])
            .with_min_inner_size([720.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "iVNC",
        options,
        Box::new(|cc| Ok(Box::new(app::IVncApp::new(cc)))),
    )
}
