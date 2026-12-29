//! Link's colours: flat, in black, white and grey.
use egui::{Color32, FontData, FontDefinitions, FontFamily, Stroke, Visuals};

#[derive(Clone, Copy)]
pub struct Colors {
    pub dark: bool, pub bg: Color32, pub side: Color32, pub border: Color32, pub border_strong: Color32, pub field: Color32, pub button: Color32, pub button_hover: Color32,
    pub hover: Color32, pub active: Color32, pub text: Color32, pub muted: Color32, pub faint: Color32, pub icon: Color32, pub accent: Color32, pub on_accent: Color32,
    pub red: Color32, pub green: Color32, pub orange: Color32,
}
const fn c(v: u32) -> Color32 { Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8) }
impl Colors {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self { dark, bg: c(0x1e1e1e), side: c(0x262626), border: c(0x363636), border_strong: c(0x474747), field: c(0x2b2b2b), button: c(0x363636), button_hover: c(0x3f3f3f),
                hover: Color32::from_white_alpha(18), active: Color32::from_white_alpha(28), text: c(0xdadada), muted: c(0xb3b3b3), faint: c(0x7d7d7d), icon: c(0xa3a3a3), accent: c(0xe8e8e8), on_accent: c(0x141414),
                red: c(0xfb464c), green: c(0x44cf6e), orange: c(0xe9973f) }
        } else {
            Self { dark, bg: c(0xffffff), side: c(0xf6f6f6), border: c(0xe3e3e3), border_strong: c(0xd0d0d0), field: c(0xffffff), button: c(0xffffff), button_hover: c(0xf2f2f2),
                hover: Color32::from_black_alpha(14), active: Color32::from_black_alpha(23), text: c(0x222222), muted: c(0x5c5c5c), faint: c(0x8a8a8a), icon: c(0x5c5c5c), accent: c(0x222222), on_accent: c(0xffffff),
                red: c(0xd92d33), green: c(0x1f9d4d), orange: c(0xb96a14) }
        }
    }
    pub fn apply(&self, ctx: &egui::Context) {
        ctx.set_theme(if self.dark { egui::Theme::Dark } else { egui::Theme::Light });
        let mut v = if self.dark { Visuals::dark() } else { Visuals::light() };
        v.panel_fill = self.bg;
        v.window_fill = self.side;
        v.window_stroke = Stroke::new(1.0, self.border_strong);
        v.window_shadow = egui::Shadow::NONE;
        v.popup_shadow = egui::Shadow::NONE;
        v.override_text_color = Some(self.text);
        v.extreme_bg_color = self.field;
        v.selection.bg_fill = if self.dark { c(0x4a4a4a) } else { c(0xcfcfcf) };
        v.selection.stroke = Stroke::new(1.0, self.text);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        ctx.set_visuals(v);
        ctx.all_styles_mut(|s| { s.interaction.selectable_labels = false; s.spacing.item_spacing = egui::vec2(8.0, 6.0); });
    }
}

pub fn fonts(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let dir = std::path::PathBuf::from(std::env::var_os("WINDIR").unwrap_or("C:\\Windows".into())).join("Fonts");
    for (name, file, family) in [("ui", "segoeui.ttf", FontFamily::Proportional), ("bold", "seguisb.ttf", FontFamily::Name("bold".into()))] {
        let Ok(bytes) = std::fs::read(dir.join(file)) else { continue };
        f.font_data.insert(name.into(), std::sync::Arc::new(FontData::from_owned(bytes)));
        f.families.entry(family).or_default().insert(0, name.into());
    }
    let rest = f.families[&FontFamily::Proportional].clone();
    let bold = f.families.entry(FontFamily::Name("bold".into())).or_default();
    for name in rest { if !bold.contains(&name) { bold.push(name); } }
    ctx.set_fonts(f);
    // A click counts however long you hold the button, as everywhere in Windows.
    ctx.options_mut(|o| o.input_options.max_click_duration = f64::INFINITY);
}
pub fn bold(size: f32) -> egui::FontId { egui::FontId::new(size, FontFamily::Name("bold".into())) }
pub fn font(size: f32) -> egui::FontId { egui::FontId::proportional(size) }
