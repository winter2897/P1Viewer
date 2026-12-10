#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! Rawsight: native macOS viewer for Phase One IIQ files.

mod adjust;
mod ai;
mod app;
#[cfg(target_os = "macos")]
mod bigalloc;
mod canvas;
mod crop;
mod loader;
mod map;
mod annotate;
mod ui;
#[cfg(target_os = "macos")]
mod macos;

use std::sync::Arc;

#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: bigalloc::BigMmap = bigalloc::BigMmap;

fn main() -> eframe::Result {
    iiq::migrate_user_dirs(); // before eframe writes app.ron there
    train::relink(&train::env_dir()); // a moved folder's venv points at the old path
    train::set_app_version(env!("CARGO_PKG_VERSION"));
    let arg = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    // Empty icon = eframe leaves the Dock icon alone (else it swaps in the egui logo at launch).
    #[cfg(not(windows))]
    let icon = egui::IconData::default();
    // Windows has no bundle icon for the window: set the title-bar / taskbar icon explicitly.
    #[cfg(windows)]
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../../packaging/AppIcon-1024.png")).unwrap_or_default();
    let opts = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        // Raises the 8192 px texture cap so a full 11664 px RAW fits one texture.
        wgpu_options: pipeline::gpu::wgpu_configuration(),
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1400.0, 920.0])
            .with_min_inner_size([760.0, 480.0])
            .with_title("Rawsight")
            .with_app_id("Rawsight")
            .with_icon(icon)
            // macOS only (winit ignores these elsewhere): content under the traffic lights; Windows keeps a normal title bar.
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_drag_and_drop(true),
        #[cfg(target_os = "macos")]
        event_loop_builder: Some(Box::new(|_| macos::register())),
        ..Default::default()
    };
    eframe::run_native(
        "Rawsight",
        opts,
        Box::new(move |cc| {
            canvas::init(cc);
            #[cfg(target_os = "macos")]
            macos::set_ctx(&cc.egui_ctx);
            setup_style(&cc.egui_ctx);
            Ok(Box::new(app::App::new(cc, arg)))
        }),
    )
}

fn setup_style(ctx: &egui::Context) {
    #[cfg(not(windows))]
    use egui::epaint::text::{FontTweak, VariationCoords};
    use egui::{FontData, FontFamily};
    let mut fonts = egui::FontDefinitions::default();
    let mut semibold = fonts.families[&FontFamily::Proportional].clone();
    // System font (San Francisco, variable): regular + a semibold instance of the same bytes.
    #[cfg(not(windows))]
    if let Ok(bytes) = std::fs::read("/System/Library/Fonts/SFNS.ttf") {
        let b: &'static [u8] = Box::leak(bytes.into_boxed_slice());
        let inst = |w: f32| Arc::new(FontData::from_static(b).tweak(FontTweak { coords: VariationCoords::new([(b"wght", w)]), ..Default::default() }));
        fonts.font_data.insert("sf".into(), inst(400.0));
        fonts.font_data.insert("sf-semibold".into(), inst(600.0));
        fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "sf".into());
        semibold.insert(0, "sf-semibold".into());
    }
    // Windows: Segoe UI (static faces, one file per weight); egui defaults if missing.
    #[cfg(windows)]
    {
        let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| r"C:\Windows".into())).join("Fonts");
        if let Ok(b) = std::fs::read(dir.join("segoeui.ttf")) {
            fonts.font_data.insert("sf".into(), Arc::new(FontData::from_owned(b)));
            fonts.families.get_mut(&FontFamily::Proportional).unwrap().insert(0, "sf".into());
        }
        if let Ok(b) = std::fs::read(dir.join("seguisb.ttf")) {
            fonts.font_data.insert("sf-semibold".into(), Arc::new(FontData::from_owned(b)));
            semibold.insert(0, "sf-semibold".into());
        }
    }
    fonts.families.insert(FontFamily::Name("semibold".into()), semibold);
    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    fonts.families.get_mut(&FontFamily::Name("semibold".into())).unwrap().insert(1, "phosphor".into());
    ctx.set_fonts(fonts);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        use egui::{Color32, FontFamily::Proportional, FontId, TextStyle};
        s.text_styles = [
            (TextStyle::Small, FontId::new(10.5, Proportional)),
            (TextStyle::Body, FontId::new(13.0, Proportional)),
            (TextStyle::Button, FontId::new(13.0, Proportional)),
            (TextStyle::Heading, FontId::new(15.0, FontFamily::Name("semibold".into()))),
            (TextStyle::Monospace, FontId::new(12.0, egui::FontFamily::Monospace)),
        ]
        .into();
        let v = &mut s.visuals;
        *v = egui::Visuals::dark();
        v.override_text_color = Some(Color32::from_gray(235));
        v.window_fill = ui::GLASS;
        v.panel_fill = Color32::BLACK;
        v.window_stroke = egui::Stroke::new(1.0, Color32::from_white_alpha(20));
        v.window_corner_radius = 12.into();
        v.menu_corner_radius = 10.into();
        v.selection.bg_fill = ui::BLUE;
        v.hyperlink_color = ui::BLUE;
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
    });
}
