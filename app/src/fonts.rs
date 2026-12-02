//! Fontes: usa a Noto Sans *variável* do sistema quando existir (negrito de verdade via
//! eixo `wght`), com as fontes embutidas do egui como fallback (emoji, símbolos).

use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily};

const SANS: &[&str] = &[
    "/usr/share/fonts/google-noto-vf/NotoSans[wght].ttf",
    "/usr/share/fonts/noto/NotoSans[wght].ttf",
    "/usr/share/fonts/truetype/noto/NotoSans[wght].ttf",
];
const MONO: &[&str] = &[
    "/usr/share/fonts/google-noto-vf/NotoSansMono[wght].ttf",
    "/usr/share/fonts/noto/NotoSansMono[wght].ttf",
    "/usr/share/fonts/truetype/noto/NotoSansMono[wght].ttf",
];

fn first_existing(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

/// Instala as fontes. Retorna `true` se a fonte variável foi carregada
/// (aí `wght` funciona e o negrito fica real).
pub fn setup(ctx: &egui::Context) -> bool {
    let mut defs = FontDefinitions::default();
    let mut variable = false;
    if let Some(bytes) = first_existing(SANS) {
        defs.font_data.insert("noto-sans".into(), Arc::new(FontData::from_owned(bytes)));
        if let Some(fam) = defs.families.get_mut(&FontFamily::Proportional) {
            fam.insert(0, "noto-sans".into());
        }
        variable = true;
    }
    if let Some(bytes) = first_existing(MONO) {
        defs.font_data.insert("noto-mono".into(), Arc::new(FontData::from_owned(bytes)));
        if let Some(fam) = defs.families.get_mut(&FontFamily::Monospace) {
            fam.insert(0, "noto-mono".into());
        }
    }
    ctx.set_fonts(defs);
    variable
}
