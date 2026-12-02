//! Converte o Markdown do Obsidian para CommonMark que o renderizador entende.
//!
//! - `[[Nota|alias]]`   -> `[alias](<rs-note:IDX>)` (ou `rs-missing:` se não existir)
//! - `![[img.png]]`     -> `![](<file:///abs/img.png>)`
//! - `![[Nota]]`        -> conteúdo da nota citado (transclusão, 1 nível)
//! - `#tag`             -> `[#tag](<rs-tag:tag>)`
//! - `> [!tip] Título`  -> `> [!TIP]` + título em negrito (alerta do renderizador)
//! - `%%comentário%%`   -> removido (o Obsidian esconde no modo leitura)
//!
//! Os destinos `rs-*` são devolvidos em `Preview::hooks` pra UI interceptar o clique.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::parse::{code_ranges, in_ranges, parse_links, parse_tags};
use crate::vault::Vault;

pub const NOTE_SCHEME: &str = "rs-note:";
pub const MISSING_SCHEME: &str = "rs-missing:";
pub const TAG_SCHEME: &str = "rs-tag:";

/// Tipos de callout que o renderizador conhece (em maiúsculas).
pub const CALLOUTS: &[&str] = &[
    "NOTE", "ABSTRACT", "INFO", "TODO", "TIP", "SUCCESS", "QUESTION", "WARNING", "FAILURE",
    "DANGER", "BUG", "EXAMPLE", "QUOTE",
];

const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"];

pub struct Preview {
    pub markdown: String,
    /// Destinos de link que a UI deve tratar (registrar como link hook).
    pub hooks: Vec<String>,
}

static CALLOUT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^([ \t]*>[ \t]*)\[!([A-Za-z-]+)\][+-]?[ \t]*(.*)$").expect("regex válida")
});
static COMMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?s)%%.*?%%").expect("regex válida"));

fn callout_kind(raw: &str) -> &'static str {
    let k = raw.to_lowercase();
    let mapped = match k.as_str() {
        "summary" | "tldr" => "ABSTRACT",
        "hint" | "important" => "TIP",
        "check" | "done" => "SUCCESS",
        "help" | "faq" => "QUESTION",
        "caution" | "attention" => "WARNING",
        "fail" | "missing" => "FAILURE",
        "error" => "DANGER",
        "cite" => "QUOTE",
        _ => "",
    };
    if !mapped.is_empty() {
        return mapped;
    }
    let up = k.to_uppercase();
    CALLOUTS.iter().copied().find(|c| *c == up).unwrap_or("NOTE")
}

/// Escapa texto que vai dentro de `[...]` de um link.
fn escape_label(s: &str) -> String {
    s.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]")
}

/// Gera o Markdown de preview da nota `idx` a partir de `text` (o conteúdo completo,
/// possivelmente ainda não salvo; o frontmatter é descartado).
pub fn to_preview(vault: &Vault, idx: usize, text: &str) -> Preview {
    let mut hooks = Vec::new();
    let (_, body) = crate::parse::split_frontmatter(text);
    let markdown = convert(vault, idx, &text[body..], true, &mut hooks);
    hooks.sort();
    hooks.dedup();
    Preview { markdown, hooks }
}

fn convert(vault: &Vault, idx: usize, text: &str, allow_embed: bool, hooks: &mut Vec<String>) -> String {
    let code = code_ranges(text);
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();

    for m in COMMENT.find_iter(text) {
        if !in_ranges(&code, m.start()) {
            edits.push((m.range(), String::new()));
        }
    }

    for link in parse_links(text, &code) {
        let label = escape_label(&link.display());
        let replacement = if link.embed {
            let ext = link.target.rsplit('.').next().unwrap_or("").to_lowercase();
            let is_note = !link.target.contains('.') || ext == "md";
            if !is_note {
                match vault.resolve_attachment(&link.target) {
                    Some(abs) if IMAGE_EXT.contains(&ext.as_str()) => {
                        format!("![{}](<file://{}>)", escape_label(&link.target), abs.display())
                    }
                    Some(abs) => format!("[📎 {}](<file://{}>)", escape_label(&link.target), abs.display()),
                    None => format!("*⚠ anexo não encontrado: {}*", escape_label(&link.target)),
                }
            } else {
                note_link(vault, idx, &link.target, &label, hooks, allow_embed)
            }
        } else {
            note_link(vault, idx, &link.target, &label, hooks, false)
        };
        edits.push((link.span.clone(), replacement));
    }

    for (tag, span) in parse_tags(text, &code) {
        let dest = format!("{TAG_SCHEME}{tag}");
        edits.push((span, format!("[#{}](<{dest}>)", escape_label(&tag))));
        hooks.push(dest);
    }

    for cap in CALLOUT.captures_iter(text) {
        let whole = cap.get(0).expect("grupo 0");
        if in_ranges(&code, whole.start()) {
            continue;
        }
        let prefix = &cap[1];
        let kind = callout_kind(&cap[2]);
        let title = cap[3].trim();
        let rep = if title.is_empty() {
            format!("{prefix}[!{kind}]")
        } else {
            format!("{prefix}[!{kind}]\n{prefix}**{title}**")
        };
        edits.push((whole.range(), rep));
    }

    apply_edits(text, edits)
}

fn note_link(
    vault: &Vault,
    from: usize,
    target: &str,
    label: &str,
    hooks: &mut Vec<String>,
    transclude: bool,
) -> String {
    match vault.resolve(target, Some(from)) {
        Some(t) => {
            let dest = format!("{NOTE_SCHEME}{t}");
            hooks.push(dest.clone());
            let link = format!("[{label}](<{dest}>)");
            if transclude && t != from {
                // Transclusão simples: o corpo da nota embutida, citado, sem embeds aninhados.
                let inner = convert(vault, t, vault.notes[t].body(), false, hooks);
                let mut out = format!("\n> 📄 {link}\n>\n");
                for line in inner.lines().take(60) {
                    out.push_str("> ");
                    out.push_str(line);
                    out.push('\n');
                }
                out
            } else {
                link
            }
        }
        None => {
            let dest = format!("{MISSING_SCHEME}{}", target.replace(['<', '>', '\n'], ""));
            hooks.push(dest.clone());
            format!("[{label}](<{dest}>)")
        }
    }
}

/// Aplica substituições não sobrepostas (as que se sobrepõem a uma anterior são ignoradas).
fn apply_edits(text: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(r, _)| (r.start, std::cmp::Reverse(r.end)));
    let mut out = String::with_capacity(text.len() + edits.len() * 16);
    let mut pos = 0;
    for (r, rep) in edits {
        if r.start < pos {
            continue;
        }
        out.push_str(&text[pos..r.start]);
        out.push_str(&rep);
        pos = r.end;
    }
    out.push_str(&text[pos..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_sem_sobreposicao() {
        let s = apply_edits("abcdef", vec![(1..3, "X".into()), (2..4, "Y".into()), (4..5, "Z".into())]);
        assert_eq!(s, "aXdZf");
    }

    #[test]
    fn callout_mapeado() {
        assert_eq!(callout_kind("tip"), "TIP");
        assert_eq!(callout_kind("faq"), "QUESTION");
        assert_eq!(callout_kind("qualquer"), "NOTE");
    }
}
