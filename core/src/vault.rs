//! O vault: carrega as notas, resolve links e mantém os índices (backlinks, tags).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use walkdir::WalkDir;

use crate::parse::{self, Frontmatter, Link};

/// Uma nota `.md` carregada na memória.
#[derive(Debug, Clone)]
pub struct Note {
    /// Caminho relativo à raiz do vault, sempre com `/` (ex.: `05 - Projetos/Rustsidian.md`).
    pub rel: String,
    /// Nome sem extensão (é o que o `[[link]]` usa).
    pub name: String,
    pub content: String,
    /// Onde o corpo começa (depois do frontmatter).
    pub body_offset: usize,
    pub frontmatter: Frontmatter,
    pub links: Vec<Link>,
    /// Tags do corpo + do frontmatter, sem `#`, sem repetição.
    pub tags: Vec<String>,
    pub modified: Option<SystemTime>,
}

impl Note {
    fn parse(rel: String, content: String, modified: Option<SystemTime>) -> Self {
        let name = Path::new(&rel)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (yaml, body_offset) = parse::split_frontmatter(&content);
        let frontmatter = yaml.map(parse::parse_frontmatter).unwrap_or_default();
        let code = parse::code_ranges(&content);
        // Inclui links do frontmatter (ex.: `relacionados: [[X]]`): o Obsidian conta como link.
        let links = parse::parse_links(&content, &code);
        let mut tags: Vec<String> = frontmatter.tags.clone();
        for (t, span) in parse::parse_tags(&content, &code) {
            let inside_link = links.iter().any(|l| l.span.contains(&span.start));
            if span.start >= body_offset && !inside_link && !tags.contains(&t) {
                tags.push(t);
            }
        }
        Self { rel, name, content, body_offset, frontmatter, links, tags, modified }
    }

    pub fn body(&self) -> &str {
        &self.content[self.body_offset..]
    }

    /// Pasta da nota, relativa ao vault ("" se estiver na raiz).
    pub fn folder(&self) -> &str {
        self.rel.rsplit_once('/').map_or("", |(d, _)| d)
    }
}

/// Uma linha que bateu numa busca.
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub note: usize,
    /// Número da linha (a partir de 0); `None` quando só o nome do arquivo bateu.
    pub line: Option<usize>,
    pub text: String,
}

/// Pasta na árvore de arquivos.
#[derive(Debug, Clone, Default)]
pub struct Folder {
    pub name: String,
    pub rel: String,
    pub folders: Vec<Folder>,
    /// Índices das notas desta pasta (não recursivo), ordenados por nome.
    pub notes: Vec<usize>,
    /// Total de notas dentro, recursivo (o "note count" do explorador).
    pub count: usize,
}

pub struct Vault {
    pub root: PathBuf,
    pub read_only: bool,
    pub notes: Vec<Note>,
    /// Anexos (tudo que não é `.md`), relativos à raiz.
    pub attachments: Vec<String>,
    /// Todas as pastas, inclusive vazias, relativas à raiz.
    pub dirs: Vec<String>,
    by_rel: HashMap<String, usize>,
    by_name: HashMap<String, Vec<usize>>,
    attach_by_name: HashMap<String, Vec<usize>>,
    backlinks: Vec<Vec<usize>>,
    tags: BTreeMap<String, Vec<usize>>,
}

/// Pastas que o Obsidian (e nós) ignoramos.
fn ignored(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules"
}

fn rel_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

impl Vault {
    pub fn open(root: impl Into<PathBuf>, read_only: bool) -> Result<Self> {
        let root: PathBuf = root.into();
        if !root.is_dir() {
            bail!("{} não é uma pasta", root.display());
        }
        let mut v = Self {
            root,
            read_only,
            notes: Vec::new(),
            attachments: Vec::new(),
            dirs: Vec::new(),
            by_rel: HashMap::new(),
            by_name: HashMap::new(),
            attach_by_name: HashMap::new(),
            backlinks: Vec::new(),
            tags: BTreeMap::new(),
        };
        v.rescan()?;
        Ok(v)
    }

    /// Relê tudo do disco.
    pub fn rescan(&mut self) -> Result<()> {
        let mut notes = Vec::new();
        let mut attachments = Vec::new();
        let mut dirs = Vec::new();
        let walker = WalkDir::new(&self.root)
            .min_depth(1)
            .into_iter()
            .filter_entry(|e| !ignored(&e.file_name().to_string_lossy()));
        for entry in walker.filter_map(|e| e.ok()) {
            let rel = rel_of(&self.root, entry.path());
            if entry.file_type().is_dir() {
                dirs.push(rel);
            } else if rel.to_lowercase().ends_with(".md") {
                let content = match fs::read_to_string(entry.path()) {
                    Ok(c) => c,
                    Err(_) => continue, // arquivo não-UTF-8: ignora em vez de quebrar
                };
                let modified = entry.metadata().ok().and_then(|m| m.modified().ok());
                notes.push(Note::parse(rel, content, modified));
            } else {
                attachments.push(rel);
            }
        }
        notes.sort_by_key(|n| n.rel.to_lowercase());
        dirs.sort_by_key(|d| d.to_lowercase());
        self.notes = notes;
        self.attachments = attachments;
        self.dirs = dirs;
        self.reindex();
        Ok(())
    }

    fn reindex(&mut self) {
        self.by_rel.clear();
        self.by_name.clear();
        self.attach_by_name.clear();
        self.tags.clear();
        for (i, n) in self.notes.iter().enumerate() {
            self.by_rel.insert(n.rel.clone(), i);
            self.by_name.entry(n.name.to_lowercase()).or_default().push(i);
            for t in &n.tags {
                self.tags.entry(t.clone()).or_default().push(i);
            }
        }
        for (i, a) in self.attachments.iter().enumerate() {
            let fname = a.rsplit('/').next().unwrap_or(a).to_lowercase();
            self.attach_by_name.entry(fname).or_default().push(i);
        }
        let mut backlinks = vec![Vec::new(); self.notes.len()];
        for (i, n) in self.notes.iter().enumerate() {
            for l in &n.links {
                if let Some(t) = self.resolve(&l.target, Some(i))
                    && t != i
                    && !backlinks[t].contains(&i)
                {
                    backlinks[t].push(i);
                }
            }
        }
        self.backlinks = backlinks;
    }

    /// Pasta onde notas novas nascem, lida do `.obsidian/app.json`
    /// (`newFileLocation: "folder"` + `newFileFolderPath`). Sem config = raiz.
    pub fn new_note_folder(&self) -> String {
        let cfg = fs::read_to_string(self.root.join(".obsidian/app.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        let Some(cfg) = cfg else { return String::new() };
        if cfg["newFileLocation"].as_str() == Some("folder")
            && let Some(p) = cfg["newFileFolderPath"].as_str()
        {
            return p.trim_matches('/').to_string();
        }
        String::new()
    }

    pub fn index_of(&self, rel: &str) -> Option<usize> {
        self.by_rel.get(rel).copied()
    }

    /// Nome pra mostrar na UI: se houver outra nota com o mesmo nome, acrescenta a pasta.
    pub fn display_name(&self, idx: usize) -> String {
        let n = &self.notes[idx];
        let dup = self.by_name.get(&n.name.to_lowercase()).is_some_and(|v| v.len() > 1);
        if dup && !n.folder().is_empty() {
            format!("{}  ·  {}", n.name, n.folder())
        } else {
            n.name.clone()
        }
    }

    pub fn abs_path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    /// Resolve o alvo de um `[[link]]` para uma nota, como o Obsidian:
    /// alvo vazio (`[[#Seção]]`) = a própria nota; com `/` = por caminho;
    /// senão por nome, preferindo a mesma pasta e depois o caminho mais curto.
    pub fn resolve(&self, target: &str, from: Option<usize>) -> Option<usize> {
        let target = target.trim();
        if target.is_empty() {
            return from;
        }
        let t = target.strip_suffix(".md").unwrap_or(target).to_lowercase();
        if t.contains('/') {
            let t = t.trim_start_matches('/');
            return self
                .notes
                .iter()
                .position(|n| {
                    let r = n.rel.to_lowercase();
                    let r = r.strip_suffix(".md").unwrap_or(&r);
                    r == t || r.ends_with(&format!("/{t}"))
                });
        }
        let cands = self.by_name.get(&t)?;
        if cands.len() == 1 {
            return Some(cands[0]);
        }
        if let Some(f) = from.map(|f| self.notes[f].folder())
            && let Some(c) = cands.iter().find(|c| self.notes[**c].folder() == f)
        {
            return Some(*c);
        }
        cands.iter().copied().min_by_key(|c| self.notes[*c].rel.len())
    }

    /// Resolve um anexo de `![[imagem.png]]` para caminho absoluto.
    pub fn resolve_attachment(&self, target: &str) -> Option<PathBuf> {
        let t = target.trim();
        let direct = self.root.join(t);
        if direct.is_file() {
            return Some(direct);
        }
        let fname = t.rsplit('/').next().unwrap_or(t).to_lowercase();
        let idx = *self.attach_by_name.get(&fname)?.first()?;
        Some(self.root.join(&self.attachments[idx]))
    }

    pub fn backlinks(&self, idx: usize) -> &[usize] {
        self.backlinks.get(idx).map_or(&[], Vec::as_slice)
    }

    /// Links de saída da nota, já resolvidos (`None` = link quebrado/nota inexistente).
    /// Um item por destino (o mesmo link repetido no texto aparece uma vez só).
    pub fn outgoing(&self, idx: usize) -> Vec<(&Link, Option<usize>)> {
        let mut seen_notes = Vec::new();
        let mut seen_missing: Vec<String> = Vec::new();
        let mut out = Vec::new();
        for l in &self.notes[idx].links {
            if l.embed && self.resolve_attachment(&l.target).is_some() {
                continue; // anexo, não nota
            }
            match self.resolve(&l.target, Some(idx)) {
                Some(t) if t == idx || seen_notes.contains(&t) => {}
                Some(t) => {
                    seen_notes.push(t);
                    out.push((l, Some(t)));
                }
                None => {
                    let key = l.target.to_lowercase();
                    if !seen_missing.contains(&key) {
                        seen_missing.push(key);
                        out.push((l, None));
                    }
                }
            }
        }
        out
    }

    pub fn tags(&self) -> &BTreeMap<String, Vec<usize>> {
        &self.tags
    }

    /// Busca no vault inteiro. Termos separados por espaço são AND, sem diferenciar
    /// maiúsculas. Filtros: `tag:nome` e `path:trecho`.
    pub fn search(&self, query: &str, limit: usize) -> Vec<SearchHit> {
        let mut terms = Vec::new();
        let mut tag_filters = Vec::new();
        let mut path_filters = Vec::new();
        for raw in query.split_whitespace() {
            let lower = raw.to_lowercase();
            if let Some(t) = lower.strip_prefix("tag:") {
                tag_filters.push(t.trim_start_matches('#').to_string());
            } else if let Some(p) = lower.strip_prefix("path:") {
                path_filters.push(p.to_string());
            } else {
                terms.push(lower);
            }
        }
        if terms.is_empty() && tag_filters.is_empty() && path_filters.is_empty() {
            return Vec::new();
        }
        let mut hits = Vec::new();
        for (i, n) in self.notes.iter().enumerate() {
            if !tag_filters.iter().all(|tf| {
                n.tags.iter().any(|t| {
                    let t = t.to_lowercase();
                    t == *tf || t.starts_with(&format!("{tf}/"))
                })
            }) {
                continue;
            }
            let rel_lower = n.rel.to_lowercase();
            if !path_filters.iter().all(|p| rel_lower.contains(p)) {
                continue;
            }
            let content_lower = n.content.to_lowercase();
            if !terms
                .iter()
                .all(|t| content_lower.contains(t) || rel_lower.contains(t))
            {
                continue;
            }
            let mut found_line = false;
            if let Some(first) = terms.first() {
                for (ln, line) in n.content.lines().enumerate() {
                    if line.to_lowercase().contains(first) {
                        hits.push(SearchHit { note: i, line: Some(ln), text: line.trim().to_string() });
                        found_line = true;
                        if hits.len() >= limit {
                            return hits;
                        }
                    }
                }
            }
            if !found_line {
                hits.push(SearchHit { note: i, line: None, text: String::new() });
            }
            if hits.len() >= limit {
                return hits;
            }
        }
        hits
    }

    /// Árvore de pastas com contagem de notas.
    pub fn tree(&self) -> Folder {
        let mut root = Folder::default();
        for d in &self.dirs {
            Self::folder_mut(&mut root, d);
        }
        for (i, n) in self.notes.iter().enumerate() {
            Self::folder_mut(&mut root, n.folder()).notes.push(i);
        }
        fn finish(f: &mut Folder, notes: &[Note]) -> usize {
            f.folders.sort_by_key(|x| x.name.to_lowercase());
            f.notes.sort_by_key(|i| notes[*i].name.to_lowercase());
            let mut c = f.notes.len();
            for sub in &mut f.folders {
                c += finish(sub, notes);
            }
            f.count = c;
            c
        }
        finish(&mut root, &self.notes);
        root
    }

    fn folder_mut<'a>(root: &'a mut Folder, rel: &str) -> &'a mut Folder {
        let mut cur = root;
        if rel.is_empty() {
            return cur;
        }
        let mut path = String::new();
        for part in rel.split('/') {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(part);
            let pos = match cur.folders.iter().position(|f| f.name == part) {
                Some(p) => p,
                None => {
                    cur.folders.push(Folder { name: part.to_string(), rel: path.clone(), ..Default::default() });
                    cur.folders.len() - 1
                }
            };
            cur = &mut cur.folders[pos];
        }
        cur
    }

    /// A nota mudou no disco desde que foi carregada? (editada pelo Obsidian, git pull...)
    pub fn changed_on_disk(&self, idx: usize) -> bool {
        let n = &self.notes[idx];
        let disk = fs::metadata(self.abs_path(&n.rel)).ok().and_then(|m| m.modified().ok());
        disk != n.modified
    }

    /// Relê uma nota do disco.
    pub fn reload_note(&mut self, idx: usize) -> Result<()> {
        let rel = self.notes[idx].rel.clone();
        let path = self.abs_path(&rel);
        let content = fs::read_to_string(&path).with_context(|| format!("lendo {}", path.display()))?;
        let modified = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        self.notes[idx] = Note::parse(rel, content, modified);
        self.reindex();
        Ok(())
    }

    fn ensure_writable(&self) -> Result<()> {
        if self.read_only {
            bail!("vault aberto em modo somente leitura");
        }
        Ok(())
    }

    /// Grava a nota de forma atômica (arquivo temporário + rename), pra nunca deixar
    /// um `.md` pela metade se o app cair no meio.
    pub fn save(&mut self, idx: usize, content: String) -> Result<()> {
        self.ensure_writable()?;
        let rel = self.notes[idx].rel.clone();
        let path = self.abs_path(&rel);
        write_atomic(&path, &content)?;
        let modified = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        self.notes[idx] = Note::parse(rel, content, modified);
        self.reindex();
        Ok(())
    }

    /// Cria uma nota nova vazia. `folder` relativo à raiz ("" = raiz).
    pub fn create_note(&mut self, folder: &str, name: &str) -> Result<usize> {
        self.ensure_writable()?;
        let name = name.trim().trim_end_matches(".md");
        if name.is_empty() || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
            bail!("nome de nota inválido: {name:?}");
        }
        let rel = if folder.is_empty() { format!("{name}.md") } else { format!("{folder}/{name}.md") };
        let path = self.abs_path(&rel);
        if path.exists() {
            bail!("já existe {rel}");
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write_atomic(&path, "")?;
        self.rescan()?;
        self.index_of(&rel).context("nota criada não apareceu no índice")
    }

    /// Renomeia/move a nota e reescreve todos os `[[links]]` que apontavam pra ela
    /// (o `alwaysUpdateLinks` do Obsidian). `new_rel` é relativo à raiz, com ou sem `.md`.
    /// Retorna `(caminho_novo, quantas outras notas tiveram links atualizados)`.
    pub fn rename_note(&mut self, idx: usize, new_rel: &str) -> Result<(String, usize)> {
        self.ensure_writable()?;
        let new_rel = new_rel.trim().trim_matches('/').replace('\\', "/");
        let new_rel = if new_rel.to_lowercase().ends_with(".md") { new_rel } else { format!("{new_rel}.md") };
        let stem = Path::new(&new_rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        if stem.is_empty() || new_rel.split('/').any(|p| p.is_empty() || p == "." || p == "..") {
            bail!("caminho inválido: {new_rel:?}");
        }
        if stem.contains([':', '*', '?', '"', '<', '>', '|', '#', '^', '[', ']']) {
            bail!("o nome não pode ter : * ? \" < > | # ^ [ ]");
        }
        let old_rel = self.notes[idx].rel.clone();
        if new_rel == old_rel {
            return Ok((new_rel, 0));
        }
        let new_path = self.abs_path(&new_rel);
        // o mesmo arquivo com outra caixa (Nota -> nota) é permitido
        if new_path.exists() && new_rel.to_lowercase() != old_rel.to_lowercase() {
            bail!("já existe {new_rel}");
        }

        // 1) acha, ANTES de mover, todo link que resolve pra esta nota
        let mut edits: Vec<(usize, Vec<Link>)> = Vec::new();
        for (i, n) in self.notes.iter().enumerate() {
            let hits: Vec<Link> = n
                .links
                .iter()
                .filter(|l| !l.target.is_empty() && self.resolve(&l.target, Some(i)) == Some(idx))
                .cloned()
                .collect();
            if !hits.is_empty() {
                edits.push((i, hits));
            }
        }

        // 2) move o arquivo
        if let Some(parent) = new_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::rename(self.abs_path(&old_rel), &new_path)
            .with_context(|| format!("movendo {old_rel} para {new_rel}"))?;

        // 3) texto novo do alvo: só o nome se ele for único no vault; senão o caminho
        let name_taken = self
            .notes
            .iter()
            .enumerate()
            .any(|(i, n)| i != idx && n.name.to_lowercase() == stem.to_lowercase());
        let path_target = new_rel.strip_suffix(".md").unwrap_or(&new_rel).to_string();

        // 4) reescreve as notas que linkavam
        let mut updated = 0;
        for (i, links) in edits {
            let mut content = self.notes[i].content.clone();
            let mut sorted = links;
            sorted.sort_by_key(|l| std::cmp::Reverse(l.span.start));
            for l in sorted {
                let target = if name_taken || l.target.contains('/') { &path_target } else { &stem };
                let mut s = String::from(if l.embed { "![[" } else { "[[" });
                s.push_str(target);
                if let Some(h) = &l.heading {
                    s.push('#');
                    s.push_str(h);
                }
                if let Some(a) = &l.alias {
                    s.push('|');
                    s.push_str(a);
                }
                s.push_str("]]");
                content.replace_range(l.span.clone(), &s);
            }
            // a própria nota (link pra si mesma) agora mora no caminho novo
            let path = if i == idx { new_path.clone() } else { self.abs_path(&self.notes[i].rel) };
            write_atomic(&path, &content)?;
            if i != idx {
                updated += 1;
            }
        }

        self.rescan()?;
        Ok((new_rel, updated))
    }

    /// Manda a nota pra `.trash/` do vault (igual à opção padrão do Obsidian).
    pub fn trash_note(&mut self, idx: usize) -> Result<()> {
        self.ensure_writable()?;
        let rel = self.notes[idx].rel.clone();
        let trash = self.root.join(".trash");
        fs::create_dir_all(&trash)?;
        let fname = Path::new(&rel).file_name().context("sem nome de arquivo")?;
        let mut dest = trash.join(fname);
        let mut n = 1;
        while dest.exists() {
            dest = trash.join(format!("{} {n}.md", self.notes[idx].name));
            n += 1;
        }
        fs::rename(self.abs_path(&rel), dest)?;
        self.rescan()
    }
}

fn write_atomic(path: &Path, content: &str) -> Result<()> {
    let dir = path.parent().context("caminho sem pasta")?;
    let fname = path.file_name().context("caminho sem nome")?.to_string_lossy();
    let tmp = dir.join(format!(".{fname}.rustsidian-tmp"));
    fs::write(&tmp, content).with_context(|| format!("gravando {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("renomeando para {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault_de_teste() -> (tempdir::Dir, Vault) {
        let d = tempdir::Dir::new();
        let w = |p: &str, c: &str| {
            let path = d.0.join(p);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, c).unwrap();
        };
        w("A.md", "---\ntags: [x]\n---\nlinka [[B]] e [[Sub/C|cê]] e [[Inexistente]] #rust");
        w("Sub/C.md", "volta pra [[A]]");
        w("Sub/B.md", "B da sub");
        w("B.md", "B da raiz");
        w(".obsidian/app.json", "{}");
        w("img/foto.png", "png");
        let v = Vault::open(&d.0, false).unwrap();
        (d, v)
    }

    #[test]
    fn indexa_e_ignora_pasta_oculta() {
        let (_d, v) = vault_de_teste();
        assert_eq!(v.notes.len(), 4);
        assert!(v.attachments.iter().any(|a| a == "img/foto.png"));
        assert!(!v.dirs.iter().any(|d| d.starts_with(".obsidian")));
    }

    #[test]
    fn resolve_prefere_mesma_pasta() {
        let (_d, v) = vault_de_teste();
        let a = v.index_of("A.md").unwrap();
        let c = v.index_of("Sub/C.md").unwrap();
        assert_eq!(v.resolve("B", Some(a)), v.index_of("B.md"));
        assert_eq!(v.resolve("B", Some(c)), v.index_of("Sub/B.md"));
        assert_eq!(v.resolve("Sub/C", None), Some(c));
        assert_eq!(v.resolve("Inexistente", None), None);
        assert!(v.resolve_attachment("foto.png").is_some());
    }

    #[test]
    fn backlinks_tags_busca() {
        let (_d, v) = vault_de_teste();
        let a = v.index_of("A.md").unwrap();
        let c = v.index_of("Sub/C.md").unwrap();
        assert_eq!(v.backlinks(a), &[c]);
        assert_eq!(v.tags()["rust"], vec![a]);
        assert_eq!(v.tags()["x"], vec![a]);
        assert_eq!(v.search("tag:rust", 10).len(), 1);
        assert_eq!(v.search("da sub", 10).len(), 1);
        assert_eq!(v.tree().count, 4);
    }

    #[test]
    fn links_no_frontmatter_e_saida_sem_repeticao() {
        let (d, _) = vault_de_teste();
        fs::write(d.0.join("D.md"), "---\nrelacionados: \"[[A]]\"\n---\n[[B]] [[B]] [[Nada]] [[nada]]").unwrap();
        let v = Vault::open(&d.0, false).unwrap();
        let a = v.index_of("A.md").unwrap();
        let dn = v.index_of("D.md").unwrap();
        assert!(v.backlinks(a).contains(&dn));
        let out = v.outgoing(dn);
        assert_eq!(out.len(), 3); // A, B, Nada
    }

    #[test]
    fn renomear_atualiza_links() {
        let (d, mut v) = vault_de_teste();
        // A tem [[B]] (resolve pra B.md da raiz) e [[Sub/C|cê]]
        fs::write(d.0.join("E.md"), "ver ![[B#Topo|bê]] e [[b]]").unwrap();
        v.rescan().unwrap();
        let b = v.index_of("B.md").unwrap();
        let (rel, n) = v.rename_note(b, "Novo/Bê novo").unwrap();
        assert_eq!(rel, "Novo/Bê novo.md");
        assert_eq!(n, 2); // A e E
        assert!(d.0.join("Novo/Bê novo.md").exists());
        assert!(!d.0.join("B.md").exists());
        let a = fs::read_to_string(d.0.join("A.md")).unwrap();
        assert!(a.contains("[[Bê novo]]"), "{a}");
        let e = fs::read_to_string(d.0.join("E.md")).unwrap();
        assert_eq!(e, "ver ![[Bê novo#Topo|bê]] e [[Bê novo]]");
        // Sub/C linka "A", que não foi renomeada: intacta
        assert_eq!(fs::read_to_string(d.0.join("Sub/C.md")).unwrap(), "volta pra [[A]]");

        // renomear pra um nome que já existe em outra pasta usa o caminho
        let c = v.index_of("Sub/C.md").unwrap();
        v.rename_note(c, "Sub/B").unwrap_err(); // Sub/B.md já existe
        let a_idx = v.index_of("A.md").unwrap();
        v.rename_note(a_idx, "Outra/B").unwrap(); // existe B em Sub -> link por caminho
        let c_txt = fs::read_to_string(d.0.join("Sub/C.md")).unwrap();
        assert_eq!(c_txt, "volta pra [[Outra/B]]");
    }

    #[test]
    fn salvar_criar_lixeira_e_somente_leitura() {
        let (d, mut v) = vault_de_teste();
        let b = v.index_of("B.md").unwrap();
        v.save(b, "novo [[A]]".into()).unwrap();
        assert_eq!(fs::read_to_string(d.0.join("B.md")).unwrap(), "novo [[A]]");
        let a = v.index_of("A.md").unwrap();
        assert_eq!(v.backlinks(a).len(), 2);
        let n = v.create_note("Sub", "Nova").unwrap();
        assert_eq!(v.notes[n].rel, "Sub/Nova.md");
        v.trash_note(n).unwrap();
        assert!(d.0.join(".trash/Nova.md").exists());
        v.read_only = true;
        assert!(v.save(0, "x".into()).is_err());
    }

    /// Pasta temporária mínima, sem dependência extra.
    mod tempdir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Self {
                use std::sync::atomic::{AtomicUsize, Ordering};
                static N: AtomicUsize = AtomicUsize::new(0);
                let p = std::env::temp_dir().join(format!(
                    "rustsidian-test-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::SeqCst)
                ));
                std::fs::create_dir_all(&p).unwrap();
                Self(p)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }
}
