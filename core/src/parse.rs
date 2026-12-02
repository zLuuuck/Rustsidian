//! Parsing da sintaxe do Obsidian: frontmatter, wikilinks, embeds e tags.
//!
//! Tudo que está dentro de bloco de código (``` / ~~~) ou de código inline (`...`) é ignorado,
//! igual ao Obsidian.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// Um `[[link]]` ou `![[embed]]` encontrado numa nota.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// Alvo como escrito, sem `#heading` e sem `|alias` (ex.: `Pasta/Nota` ou `Nota`).
    pub target: String,
    /// Parte depois do `#` (cabeçalho ou `^bloco`), se houver.
    pub heading: Option<String>,
    /// Texto depois do `|`, se houver.
    pub alias: Option<String>,
    /// `true` para `![[...]]`.
    pub embed: bool,
    /// Posição em bytes no texto original (o `[[...]]` inteiro, com o `!` se for embed).
    pub span: Range<usize>,
}

impl Link {
    /// Texto que aparece para o leitor: alias, senão o alvo (com o heading, se houver).
    pub fn display(&self) -> String {
        if let Some(a) = &self.alias {
            return a.clone();
        }
        match &self.heading {
            Some(h) if self.target.is_empty() => h.clone(),
            Some(h) => format!("{} > {}", self.target, h),
            None => self.target.clone(),
        }
    }
}

/// Frontmatter YAML já separado do corpo.
#[derive(Debug, Clone, Default)]
pub struct Frontmatter {
    /// Pares chave/valor na ordem do arquivo, com o valor já formatado como texto.
    pub fields: Vec<(String, String)>,
    pub tags: Vec<String>,
    pub aliases: Vec<String>,
}

static WIKILINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(!?)\[\[([^\[\]\n]+?)\]\]").expect("regex válida"));

// Tag do Obsidian: começa depois de início de linha ou espaço/pontuação, letras/números/_-/,
// e precisa de pelo menos um caractere não numérico.
static TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\s(\[,;])#([\p{L}\p{N}_\-/]*[\p{L}_\-/][\p{L}\p{N}_\-/]*)")
        .expect("regex válida")
});

/// Separa o frontmatter (`---\n...\n---`) do corpo.
/// Retorna `(yaml, offset_do_corpo)`; `yaml` é `None` se não houver frontmatter.
pub fn split_frontmatter(text: &str) -> (Option<&str>, usize) {
    let rest = match text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) {
        Some(r) => r,
        None => return (None, 0),
    };
    let start = text.len() - rest.len();
    let mut pos = start;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\n', '\r']);
        if trimmed == "---" || trimmed == "..." {
            let yaml = &text[start..pos];
            return (Some(yaml), pos + line.len());
        }
        pos += line.len();
    }
    (None, 0)
}

/// Lê o frontmatter. YAML inválido não derruba nada: vira frontmatter vazio.
pub fn parse_frontmatter(yaml: &str) -> Frontmatter {
    let mut fm = Frontmatter::default();
    let value: serde_yaml_ng::Value = match serde_yaml_ng::from_str(yaml) {
        Ok(v) => v,
        Err(_) => return fm,
    };
    let Some(map) = value.as_mapping() else {
        return fm;
    };
    for (k, v) in map {
        let key = yaml_to_string(k);
        let lower = key.to_lowercase();
        if lower == "tags" || lower == "tag" {
            fm.tags.extend(string_list(v).into_iter().map(|t| t.trim_start_matches('#').to_string()));
        } else if lower == "aliases" || lower == "alias" {
            fm.aliases.extend(string_list(v));
        }
        fm.fields.push((key, yaml_to_string(v)));
    }
    fm
}

/// Aceita lista YAML ou string separada por vírgula/espaço (o Obsidian aceita os dois).
fn string_list(v: &serde_yaml_ng::Value) -> Vec<String> {
    match v {
        serde_yaml_ng::Value::Sequence(seq) => seq
            .iter()
            .map(yaml_to_string)
            .filter(|s| !s.is_empty())
            .collect(),
        serde_yaml_ng::Value::String(s) => s
            .split([',', ' '])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        _ => Vec::new(),
    }
}

fn yaml_to_string(v: &serde_yaml_ng::Value) -> String {
    use serde_yaml_ng::Value as V;
    match v {
        V::Null => String::new(),
        V::Bool(b) => b.to_string(),
        V::Number(n) => n.to_string(),
        V::String(s) => s.clone(),
        V::Sequence(seq) => seq.iter().map(yaml_to_string).collect::<Vec<_>>().join(", "),
        other => serde_yaml_ng::to_string(other)
            .unwrap_or_default()
            .trim()
            .to_string(),
    }
}

/// Faixas de bytes que são código (blocos cercados e código inline).
pub fn code_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut pos = 0;
    let mut fence: Option<(char, usize, usize)> = None; // (caractere, tamanho, início)
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let fence_char = trimmed.chars().next().filter(|c| *c == '`' || *c == '~');
        let fence_len = fence_char.map_or(0, |c| trimmed.chars().take_while(|x| *x == c).count());
        match fence {
            Some((c, n, start)) => {
                if fence_char == Some(c) && fence_len >= n {
                    ranges.push(start..pos + line.len());
                    fence = None;
                }
            }
            None => {
                if let Some(c) = fence_char.filter(|_| fence_len >= 3) {
                    fence = Some((c, fence_len, pos));
                } else {
                    inline_code(line, pos, &mut ranges);
                }
            }
        }
        pos += line.len();
    }
    if let Some((_, _, start)) = fence {
        ranges.push(start..text.len());
    }
    ranges
}

fn inline_code(line: &str, offset: usize, out: &mut Vec<Range<usize>>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
            let open_end = i + run;
            // procura um fechamento com o mesmo número de crases
            let mut j = open_end;
            let mut closed = None;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let r = bytes[j..].iter().take_while(|b| **b == b'`').count();
                    if r == run {
                        closed = Some(j + r);
                        break;
                    }
                    j += r;
                } else {
                    j += 1;
                }
            }
            match closed {
                Some(end) => {
                    out.push(offset + i..offset + end);
                    i = end;
                }
                None => i = open_end,
            }
        } else {
            i += 1;
        }
    }
}

pub fn in_ranges(ranges: &[Range<usize>], pos: usize) -> bool {
    // `ranges` está ordenado por início
    let idx = ranges.partition_point(|r| r.start <= pos);
    idx > 0 && ranges[idx - 1].contains(&pos)
}

/// Extrai os wikilinks e embeds, fora de código.
pub fn parse_links(text: &str, code: &[Range<usize>]) -> Vec<Link> {
    WIKILINK
        .captures_iter(text)
        .filter_map(|cap| {
            let whole = cap.get(0)?;
            if in_ranges(code, whole.start()) {
                return None;
            }
            let embed = !cap[1].is_empty();
            let inner = &cap[2];
            let (target_part, alias) = match inner.split_once('|') {
                Some((t, a)) => (t, Some(a.trim().to_string())),
                None => (inner, None),
            };
            let (target, heading) = match target_part.split_once('#') {
                Some((t, h)) => (t.trim(), Some(h.trim().to_string())),
                None => (target_part.trim(), None),
            };
            Some(Link {
                target: target.to_string(),
                heading,
                alias,
                embed,
                span: whole.range(),
            })
        })
        .collect()
}

/// Extrai `#tags` do corpo, fora de código. Retorna `(tag, faixa_do_#tag)`.
pub fn parse_tags(text: &str, code: &[Range<usize>]) -> Vec<(String, Range<usize>)> {
    TAG.captures_iter(text)
        .filter_map(|cap| {
            let name = cap.get(1)?;
            let hash = name.start() - 1;
            if in_ranges(code, hash) {
                return None;
            }
            Some((name.as_str().to_string(), hash..name.end()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_e_corpo() {
        let t = "---\ntags: [a, b]\ndata: 2026-12-02\n---\n# Título\n";
        let (yaml, body) = split_frontmatter(t);
        let fm = parse_frontmatter(yaml.unwrap());
        assert_eq!(fm.tags, vec!["a", "b"]);
        assert_eq!(&t[body..], "# Título\n");
        assert_eq!(fm.fields[1], ("data".into(), "2026-12-02".into()));
    }

    #[test]
    fn sem_frontmatter() {
        assert_eq!(split_frontmatter("oi\n---\n"), (None, 0));
    }

    #[test]
    fn links_alias_heading_embed() {
        let t = "ver [[Pasta/Nota#Seção|apelido]] e ![[img.png]] mas não `[[code]]`";
        let links = parse_links(t, &code_ranges(t));
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].target, "Pasta/Nota");
        assert_eq!(links[0].heading.as_deref(), Some("Seção"));
        assert_eq!(links[0].alias.as_deref(), Some("apelido"));
        assert!(links[1].embed);
        assert_eq!(links[1].target, "img.png");
    }

    #[test]
    fn tags_ignoram_codigo_heading_e_numero() {
        let t = "# Título\n#projeto/rust e #2026 mas\n```\n#naoconta\n```\n#ação";
        let tags: Vec<_> = parse_tags(t, &code_ranges(t)).into_iter().map(|x| x.0).collect();
        assert_eq!(tags, vec!["projeto/rust", "ação"]);
    }
}
