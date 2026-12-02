//! Destaque de Markdown no editor: transforma o texto num `LayoutJob` com estilos.
//!
//! É um "meio Live Preview": o texto continua sendo o Markdown cru (dá pra editar tudo),
//! mas títulos ficam grandes e em negrito, `**negrito**` fica negrito, links e tags
//! coloridos, código em fonte mono com fundo, e os marcadores (`#`, `**`, `[[`) ficam apagados.
//!
//! Regra de ouro: o texto do job tem que ser byte a byte igual ao buffer, senão o cursor
//! do `TextEdit` se perde. Toda função aqui só *acrescenta* pedaços do texto original.

use std::sync::LazyLock;

use egui::epaint::text::VariationCoords;
use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontFamily, FontId, Stroke};
use regex::Regex;

#[derive(Clone, Copy)]
pub struct Palette {
    pub text: Color32,
    pub faded: Color32,
    pub strong: Color32,
    pub heading: Color32,
    pub link: Color32,
    pub tag: Color32,
    pub code_bg: Color32,
    pub code_fg: Color32,
    pub quote: Color32,
    pub highlight_bg: Color32,
    pub accent: Color32,
}

impl Palette {
    pub fn new(dark: bool) -> Self {
        if dark {
            Self {
                text: Color32::from_rgb(218, 218, 218),
                faded: Color32::from_rgb(110, 110, 110),
                strong: Color32::from_rgb(240, 240, 240),
                heading: Color32::from_rgb(235, 235, 235),
                link: Color32::from_rgb(167, 139, 250),
                tag: Color32::from_rgb(160, 130, 245),
                code_bg: Color32::from_rgb(40, 40, 44),
                code_fg: Color32::from_rgb(230, 150, 120),
                quote: Color32::from_rgb(180, 180, 180),
                highlight_bg: Color32::from_rgba_unmultiplied(255, 208, 0, 60),
                accent: Color32::from_rgb(138, 92, 245),
            }
        } else {
            Self {
                text: Color32::from_rgb(34, 34, 34),
                faded: Color32::from_rgb(160, 160, 160),
                strong: Color32::BLACK,
                heading: Color32::from_rgb(20, 20, 20),
                link: Color32::from_rgb(112, 64, 220),
                tag: Color32::from_rgb(112, 64, 220),
                code_bg: Color32::from_rgb(240, 240, 243),
                code_fg: Color32::from_rgb(190, 70, 40),
                quote: Color32::from_rgb(90, 90, 90),
                highlight_bg: Color32::from_rgba_unmultiplied(255, 208, 0, 90),
                accent: Color32::from_rgb(112, 64, 220),
            }
        }
    }
}

static LIST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\s*)([-*+]|\d+[.)])(\s+)(\[[ xX/-]\]\s)?").expect("regex"));

// Ordem importa: código primeiro (nada dentro dele é interpretado).
static INLINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?P<code>`[^`\n]+`)",
        r"|(?P<wl>!?\[\[[^\]\n]+\]\])",
        r"|(?P<md>!?\[[^\]\n]*\]\([^)\n]*\))",
        r"|(?P<b>\*\*[^*\n]+\*\*|__[^_\n]+__)",
        r"|(?P<hl>==[^=\n]+==)",
        r"|(?P<st>~~[^~\n]+~~)",
        r"|(?P<i>\*[^*\s][^*\n]*\*)",
        r"|(?P<tag>(?:^|[\s(])#[\p{L}\p{N}_/-]*[\p{L}_/-][\p{L}\p{N}_/-]*)",
        r"|(?P<url>https?://[^\s)>\]]+)",
    ))
    .expect("regex")
});

pub struct Highlighter {
    pub size: f32,
    pub palette: Palette,
    /// Fonte variável carregada? (senão o negrito vira só cor mais forte)
    pub variable: bool,
}

impl Highlighter {
    fn fmt(&self, size: f32, color: Color32) -> TextFormat {
        TextFormat { font_id: FontId::new(size, FontFamily::Proportional), color, ..Default::default() }
    }

    fn base(&self) -> TextFormat {
        self.fmt(self.size, self.palette.text)
    }

    fn mono(&self, color: Color32) -> TextFormat {
        TextFormat {
            font_id: FontId::new(self.size * 0.88, FontFamily::Monospace),
            color,
            background: self.palette.code_bg,
            ..Default::default()
        }
    }

    fn bold(&self, mut f: TextFormat) -> TextFormat {
        if self.variable {
            f.coords = VariationCoords::new([(b"wght", 700.0)]);
        }
        f
    }

    fn faded(&self, f: &TextFormat) -> TextFormat {
        TextFormat { color: self.palette.faded, ..f.clone() }
    }

    pub fn job(&self, text: &str) -> LayoutJob {
        let p = self.palette;
        let mut job = LayoutJob::default();
        let has_fm = text.starts_with("---\n") || text.starts_with("---\r\n");
        let mut in_fm = has_fm;
        let mut fence: Option<char> = None;
        let small_mono = TextFormat {
            font_id: FontId::new(self.size * 0.82, FontFamily::Monospace),
            color: p.faded,
            ..Default::default()
        };

        for (ln, line) in text.split_inclusive('\n').enumerate() {
            let body = line.trim_end_matches(['\n', '\r']);
            let eol = &line[body.len()..];
            let trimmed = body.trim_start();

            if in_fm {
                job.append(line, 0.0, small_mono.clone());
                if ln > 0 && body == "---" {
                    in_fm = false;
                }
                continue;
            }
            if let Some(c) = fence {
                job.append(line, 0.0, self.mono(p.code_fg));
                if trimmed.starts_with(&c.to_string().repeat(3)) {
                    fence = None;
                }
                continue;
            }
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                fence = trimmed.chars().next();
                job.append(line, 0.0, self.mono(p.faded));
                continue;
            }

            // título: # .. ######
            let hashes = body.chars().take_while(|c| *c == '#').count();
            if (1..=6).contains(&hashes) && body[hashes..].starts_with(' ') {
                let scale = [1.75, 1.5, 1.3, 1.15, 1.05, 1.0][hashes - 1];
                let hf = self.bold(self.fmt(self.size * scale, p.heading));
                job.append(&body[..=hashes], 0.0, self.faded(&hf));
                self.inline(&mut job, &body[hashes + 1..], &hf);
                job.append(eol, 0.0, self.base());
                continue;
            }

            // linha horizontal
            if matches!(trimmed, "---" | "***" | "___") {
                job.append(line, 0.0, self.faded(&self.base()));
                continue;
            }

            // citação / callout
            if let Some(after) = trimmed.strip_prefix('>') {
                let lead = body.len() - trimmed.len();
                let marker_end = lead + 1 + usize::from(after.starts_with(' '));
                let qf = self.fmt(self.size, p.quote);
                job.append(&body[..marker_end], 0.0, TextFormat { color: p.accent, ..qf.clone() });
                let rest = &body[marker_end..];
                if rest.starts_with("[!") {
                    // > [!tip] Título  -> tipo em destaque
                    let end = rest.find(']').map_or(rest.len(), |e| e + 1);
                    job.append(&rest[..end], 0.0, self.bold(TextFormat { color: p.accent, ..qf.clone() }));
                    self.inline(&mut job, &rest[end..], &self.bold(qf));
                } else {
                    self.inline(&mut job, rest, &qf);
                }
                job.append(eol, 0.0, self.base());
                continue;
            }

            // lista / tarefa
            if let Some(cap) = LIST.captures(body) {
                let whole = cap.get(0).map_or(0, |m| m.end());
                let marker_start = cap.get(2).map_or(0, |m| m.start());
                job.append(&body[..marker_start], 0.0, self.base());
                job.append(&body[marker_start..whole], 0.0, TextFormat { color: p.accent, ..self.base() });
                let done = cap.get(4).is_some_and(|m| m.as_str().contains(['x', 'X']));
                let mut rest_fmt = self.base();
                if done {
                    rest_fmt.color = p.faded;
                    rest_fmt.strikethrough = Stroke::new(1.0, p.faded);
                }
                self.inline(&mut job, &body[whole..], &rest_fmt);
                job.append(eol, 0.0, self.base());
                continue;
            }

            self.inline(&mut job, body, &self.base());
            job.append(eol, 0.0, self.base());
        }
        job
    }

    /// Estilos dentro da linha: código, links, negrito, itálico, destaque, tags, URLs.
    fn inline(&self, job: &mut LayoutJob, s: &str, base: &TextFormat) {
        let p = self.palette;
        let mut pos = 0;
        for cap in INLINE.captures_iter(s) {
            let m = cap.get(0).expect("grupo 0");
            job.append(&s[pos..m.start()], 0.0, base.clone());
            let t = m.as_str();
            let faded = self.faded(base);
            if cap.name("code").is_some() {
                job.append(t, 0.0, self.mono(p.code_fg));
            } else if cap.name("wl").is_some() {
                let open = if t.starts_with('!') { 3 } else { 2 };
                let link = TextFormat { color: p.link, ..base.clone() };
                job.append(&t[..open], 0.0, faded.clone());
                job.append(&t[open..t.len() - 2], 0.0, link);
                job.append(&t[t.len() - 2..], 0.0, faded);
            } else if cap.name("md").is_some() || cap.name("url").is_some() {
                job.append(t, 0.0, TextFormat { color: p.link, ..base.clone() });
            } else if cap.name("b").is_some() {
                let strong = self.bold(TextFormat { color: p.strong, ..base.clone() });
                job.append(&t[..2], 0.0, faded.clone());
                job.append(&t[2..t.len() - 2], 0.0, strong);
                job.append(&t[t.len() - 2..], 0.0, faded);
            } else if cap.name("hl").is_some() {
                let hl = TextFormat { background: p.highlight_bg, ..base.clone() };
                job.append(&t[..2], 0.0, faded.clone());
                job.append(&t[2..t.len() - 2], 0.0, hl);
                job.append(&t[t.len() - 2..], 0.0, faded);
            } else if cap.name("st").is_some() {
                let st = TextFormat { strikethrough: Stroke::new(1.0, base.color), ..base.clone() };
                job.append(&t[..2], 0.0, faded.clone());
                job.append(&t[2..t.len() - 2], 0.0, st);
                job.append(&t[t.len() - 2..], 0.0, faded);
            } else if cap.name("i").is_some() {
                let it = TextFormat { italics: true, ..base.clone() };
                job.append(&t[..1], 0.0, faded.clone());
                job.append(&t[1..t.len() - 1], 0.0, it);
                job.append(&t[t.len() - 1..], 0.0, faded);
            } else if cap.name("tag").is_some() {
                let hash = t.find('#').unwrap_or(0);
                job.append(&t[..hash], 0.0, base.clone());
                job.append(&t[hash..], 0.0, TextFormat { color: p.tag, ..base.clone() });
            } else {
                job.append(t, 0.0, base.clone());
            }
            pos = m.end();
        }
        job.append(&s[pos..], 0.0, base.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// O texto do job precisa ser idêntico ao buffer, senão o cursor do editor quebra.
    #[test]
    fn job_preserva_o_texto_byte_a_byte() {
        let h = Highlighter { size: 16.0, palette: Palette::new(true), variable: true };
        let samples = [
            "---\ntags: [a]\n---\n# Título **forte**\n\ntexto *it* `code` [[Nota|x]] #tag ==hl== ~~st~~\n",
            "> [!tip] Dica\n> corpo com [link](http://x.y)\n- [ ] tarefa\n- [x] feita\n1. um\n",
            "```rust\nfn main() {}\n```\nfim sem quebra",
            "linha\r\ncom crlf\r\n## h2\r\n",
            "", "\n\n", "* item\n***\n___\n", "acentuação ção 🦀 **negrito ção**",
            ">\n>x\n#\n# \n",
        ];
        for s in samples {
            assert_eq!(h.job(s).text, s, "texto divergiu para {s:?}");
        }
    }
}
