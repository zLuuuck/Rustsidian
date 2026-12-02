//! Interface egui do Rustsidian.
//!
//! Padrão: a UI nunca altera o vault no meio do desenho. Cada clique vira uma `Action`
//! que é aplicada no fim do frame (`apply_actions`). Isso evita brigar com o borrow
//! checker e mantém os índices das notas consistentes.

use std::time::{Duration, Instant};

use egui::{
    Color32, FontId, Id, Key, KeyboardShortcut, Modifiers, RichText, ScrollArea, TextStyle,
    ViewportCommand,
};
use egui_commonmark::{Alert, AlertBundle, CommonMarkCache, CommonMarkViewer};
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use rustsidian_core::markdown::{self, Preview};
use rustsidian_core::vault::Folder;
use rustsidian_core::{SearchHit, Vault, parse};

use crate::Config;

const ACCENT: Color32 = Color32::from_rgb(138, 92, 245); // roxo do Obsidian
const DISK_CHECK_EVERY: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Edit,
    Read,
    Split,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LeftTab {
    Files,
    Search,
    Tags,
}

enum Action {
    Open(usize),
    Save,
    Back,
    Forward,
    AskNewNote(String),
    CreateAndOpen { folder: String, name: String },
    AskTrash(usize),
    Trash(usize),
    SearchFor(String),
    Rescan,
    ReloadFromDisk,
}

/// O que fazer depois que o usuário decidir sobre alterações não salvas.
#[derive(Clone)]
enum Pending {
    Open(usize, bool),
    Quit,
}

struct Switcher {
    query: String,
    selected: usize,
    just_opened: bool,
}

pub struct RustsidianApp {
    vault: Vault,
    config: Config,
    tree: Folder,

    current: Option<usize>,
    buffer: String,
    dirty: bool,
    word_count: usize,
    mode: Mode,

    preview: Option<Preview>,
    preview_stale: bool,
    md_cache: CommonMarkCache,
    alerts: AlertBundle,

    left_tab: LeftTab,
    show_right: bool,
    search_query: String,
    search_hits: Vec<SearchHit>,
    focus_search: bool,
    tag_filter: String,

    back: Vec<String>,
    forward: Vec<String>,

    switcher: Option<Switcher>,
    new_note: Option<(String, String)>,
    confirm_trash: Option<usize>,
    pending: Option<Pending>,
    disk_conflict: bool,
    allow_close: bool,

    matcher: SkimMatcherV2,
    actions: Vec<Action>,
    status: String,
    last_disk_check: Instant,
    was_focused: bool,
}

impl RustsidianApp {
    pub fn new(cc: &eframe::CreationContext<'_>, vault: Vault, config: Config) -> Self {
        setup_style(&cc.egui_ctx);
        let tree = vault.tree();
        let start = config.last_note.as_deref().and_then(|rel| vault.index_of(rel));
        let mut app = Self {
            status: format!("{} notas carregadas", vault.notes.len()),
            vault,
            config,
            tree,
            current: None,
            buffer: String::new(),
            dirty: false,
            word_count: 0,
            mode: Mode::Read,
            preview: None,
            preview_stale: true,
            md_cache: CommonMarkCache::default(),
            alerts: obsidian_callouts(),
            left_tab: LeftTab::Files,
            show_right: true,
            search_query: String::new(),
            search_hits: Vec::new(),
            focus_search: false,
            tag_filter: String::new(),
            back: Vec::new(),
            forward: Vec::new(),
            switcher: None,
            new_note: None,
            confirm_trash: None,
            pending: None,
            disk_conflict: false,
            allow_close: false,
            matcher: SkimMatcherV2::default(),
            actions: Vec::new(),
            last_disk_check: Instant::now(),
            was_focused: true,
        };
        if let Some(i) = start {
            app.open_now(i, false, &cc.egui_ctx);
        }
        app
    }

    // ---------------------------------------------------------------- ações

    fn current_rel(&self) -> Option<String> {
        self.current.map(|i| self.vault.notes[i].rel.clone())
    }

    fn open_now(&mut self, idx: usize, push_history: bool, ctx: &egui::Context) {
        if idx >= self.vault.notes.len() {
            return;
        }
        if push_history
            && let Some(rel) = self.current_rel()
            && Some(idx) != self.current
        {
            self.back.push(rel);
            self.forward.clear();
        }
        let note = &self.vault.notes[idx];
        self.current = Some(idx);
        self.buffer = note.content.clone();
        self.dirty = false;
        self.disk_conflict = false;
        self.preview_stale = true;
        self.word_count = count_words(&self.buffer);
        ctx.send_viewport_cmd(ViewportCommand::Title(format!("{} — Rustsidian", note.name)));
        self.config.last_note = Some(note.rel.clone());
        self.config.save();
    }

    fn request_open(&mut self, idx: usize, push_history: bool, ctx: &egui::Context) {
        if self.dirty && Some(idx) != self.current {
            self.pending = Some(Pending::Open(idx, push_history));
        } else {
            self.open_now(idx, push_history, ctx);
        }
    }

    fn save(&mut self) -> bool {
        let Some(idx) = self.current else { return true };
        if !self.dirty {
            return true;
        }
        match self.vault.save(idx, self.buffer.clone()) {
            Ok(()) => {
                self.dirty = false;
                self.disk_conflict = false;
                self.preview_stale = true;
                self.status = format!("Salvo: {}", self.vault.notes[idx].rel);
                true
            }
            Err(e) => {
                self.status = format!("Erro ao salvar: {e:#}");
                false
            }
        }
    }

    /// Depois de qualquer operação que reordena as notas, reencontra a nota atual pelo caminho.
    fn after_structure_change(&mut self, keep_rel: Option<String>) {
        self.tree = self.vault.tree();
        self.current = keep_rel.as_deref().and_then(|r| self.vault.index_of(r));
        if self.current.is_none() {
            self.buffer.clear();
            self.dirty = false;
        }
        self.search_hits.clear();
        if !self.search_query.is_empty() {
            self.search_hits = self.vault.search(&self.search_query, 500);
        }
        self.preview_stale = true;
    }

    fn apply_actions(&mut self, ctx: &egui::Context) {
        let actions = std::mem::take(&mut self.actions);
        for action in actions {
            match action {
                Action::Open(i) => self.request_open(i, true, ctx),
                Action::Save => {
                    self.save();
                }
                Action::Back => {
                    if let Some(rel) = self.back.pop()
                        && let Some(i) = self.vault.index_of(&rel)
                    {
                        if let Some(cur) = self.current_rel() {
                            self.forward.push(cur);
                        }
                        self.request_open(i, false, ctx);
                    }
                }
                Action::Forward => {
                    if let Some(rel) = self.forward.pop()
                        && let Some(i) = self.vault.index_of(&rel)
                    {
                        if let Some(cur) = self.current_rel() {
                            self.back.push(cur);
                        }
                        self.request_open(i, false, ctx);
                    }
                }
                Action::AskNewNote(folder) => {
                    if self.vault.read_only {
                        self.status = "Modo somente leitura: não dá pra criar nota".into();
                    } else {
                        self.new_note = Some((folder, String::new()));
                    }
                }
                Action::CreateAndOpen { folder, name } => {
                    let keep = self.current_rel();
                    match self.vault.create_note(&folder, &name) {
                        Ok(_) => {
                            let rel = if folder.is_empty() {
                                format!("{}.md", name.trim())
                            } else {
                                format!("{folder}/{}.md", name.trim())
                            };
                            self.after_structure_change(keep);
                            if let Some(i) = self.vault.index_of(&rel) {
                                self.request_open(i, true, ctx);
                                if self.mode == Mode::Read {
                                    self.mode = Mode::Edit;
                                }
                            }
                            self.status = format!("Criada: {rel}");
                        }
                        Err(e) => self.status = format!("Erro ao criar nota: {e:#}"),
                    }
                }
                Action::AskTrash(i) => self.confirm_trash = Some(i),
                Action::Trash(i) => {
                    let keep = if Some(i) == self.current { None } else { self.current_rel() };
                    let rel = self.vault.notes[i].rel.clone();
                    match self.vault.trash_note(i) {
                        Ok(()) => {
                            self.after_structure_change(keep);
                            self.status = format!("Movida pra .trash: {rel}");
                        }
                        Err(e) => self.status = format!("Erro: {e:#}"),
                    }
                }
                Action::SearchFor(q) => {
                    self.left_tab = LeftTab::Search;
                    self.search_query = q;
                    self.search_hits = self.vault.search(&self.search_query, 500);
                }
                Action::Rescan => {
                    let keep = self.current_rel();
                    match self.vault.rescan() {
                        Ok(()) => {
                            self.after_structure_change(keep);
                            self.status = format!("Vault relido: {} notas", self.vault.notes.len());
                        }
                        Err(e) => self.status = format!("Erro ao reler: {e:#}"),
                    }
                }
                Action::ReloadFromDisk => {
                    if let Some(i) = self.current
                        && self.vault.reload_note(i).is_ok()
                    {
                        self.open_now(i, false, ctx);
                        self.status = "Recarregada do disco".into();
                    }
                }
            }
        }
    }

    /// Detecta mudança no disco (Obsidian aberto junto, git pull...).
    fn check_disk(&mut self, ctx: &egui::Context) {
        let focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let regained_focus = focused && !self.was_focused;
        self.was_focused = focused;
        if regained_focus && !self.dirty {
            self.actions.push(Action::Rescan);
            return;
        }
        if self.last_disk_check.elapsed() < DISK_CHECK_EVERY {
            return;
        }
        self.last_disk_check = Instant::now();
        if let Some(i) = self.current
            && self.vault.changed_on_disk(i)
        {
            if self.dirty {
                self.disk_conflict = true;
            } else {
                self.actions.push(Action::ReloadFromDisk);
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = |k| KeyboardShortcut::new(Modifiers::COMMAND, k);
        let cmd_shift = |k| KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, k);
        let alt = |k| KeyboardShortcut::new(Modifiers::ALT, k);
        ctx.input_mut(|i| {
            if i.consume_shortcut(&cmd(Key::S)) {
                self.actions.push(Action::Save);
            }
            if i.consume_shortcut(&cmd(Key::O)) || i.consume_shortcut(&cmd(Key::P)) {
                self.switcher = Some(Switcher { query: String::new(), selected: 0, just_opened: true });
            }
            if i.consume_shortcut(&cmd(Key::E)) {
                self.mode = if self.mode == Mode::Read { Mode::Edit } else { Mode::Read };
            }
            if i.consume_shortcut(&cmd_shift(Key::F)) {
                self.left_tab = LeftTab::Search;
                self.focus_search = true;
            }
            if i.consume_shortcut(&cmd(Key::N)) {
                let folder = self.vault.new_note_folder();
                self.actions.push(Action::AskNewNote(folder));
            }
            if i.consume_shortcut(&alt(Key::ArrowLeft)) {
                self.actions.push(Action::Back);
            }
            if i.consume_shortcut(&alt(Key::ArrowRight)) {
                self.actions.push(Action::Forward);
            }
            if i.consume_shortcut(&KeyboardShortcut::new(Modifiers::NONE, Key::F5)) {
                self.actions.push(Action::Rescan);
            }
        });
    }

    // ---------------------------------------------------------------- painéis

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.add_enabled(!self.back.is_empty(), egui::Button::new("⬅")).on_hover_text("Voltar (Alt+←)").clicked() {
                self.actions.push(Action::Back);
            }
            if ui.add_enabled(!self.forward.is_empty(), egui::Button::new("➡")).on_hover_text("Avançar (Alt+→)").clicked() {
                self.actions.push(Action::Forward);
            }
            ui.separator();
            if let Some(i) = self.current {
                let rel = &self.vault.notes[i].rel;
                let title = if self.dirty { format!("● {rel}") } else { rel.clone() };
                ui.label(RichText::new(title).strong());
            } else {
                ui.label(RichText::new("Nenhuma nota aberta (Ctrl+O)").weak());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.toggle_value(&mut self.show_right, "🔗").on_hover_text("Painel de links");
                ui.separator();
                ui.selectable_value(&mut self.mode, Mode::Split, "⇔ Dividir");
                ui.selectable_value(&mut self.mode, Mode::Edit, "✏ Editar");
                ui.selectable_value(&mut self.mode, Mode::Read, "📖 Ler");
                ui.separator();
                if self.vault.read_only {
                    ui.label(RichText::new("SOMENTE LEITURA").color(Color32::from_rgb(230, 160, 40)).strong());
                } else if ui.add_enabled(self.dirty, egui::Button::new("💾 Salvar")).on_hover_text("Ctrl+S").clicked() {
                    self.actions.push(Action::Save);
                }
            });
        });
    }

    fn left_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.left_tab, LeftTab::Files, "📁 Arquivos");
            ui.selectable_value(&mut self.left_tab, LeftTab::Search, "🔍 Busca");
            ui.selectable_value(&mut self.left_tab, LeftTab::Tags, "🏷 Tags");
        });
        ui.separator();
        match self.left_tab {
            LeftTab::Files => self.files_tab(ui),
            LeftTab::Search => self.search_tab(ui),
            LeftTab::Tags => self.tags_tab(ui),
        }
    }

    fn files_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("📝 Nova").on_hover_text("Nova nota (Ctrl+N)").clicked() {
                self.actions.push(Action::AskNewNote(self.vault.new_note_folder()));
            }
            if ui.button("🔄").on_hover_text("Reler o vault (F5)").clicked() {
                self.actions.push(Action::Rescan);
            }
            ui.label(RichText::new(format!("{} notas", self.tree.count)).weak());
        });
        let tree = std::mem::take(&mut self.tree);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.folder_ui(ui, &tree);
        });
        self.tree = tree;
    }

    fn folder_ui(&mut self, ui: &mut egui::Ui, folder: &Folder) {
        for sub in &folder.folders {
            let header = egui::CollapsingHeader::new(format!("📁 {}   {}", sub.name, sub.count))
                .id_salt(&sub.rel)
                .default_open(false)
                .show(ui, |ui| self.folder_ui(ui, sub));
            header.header_response.context_menu(|ui| {
                if ui.button("📝 Nova nota aqui").clicked() {
                    self.actions.push(Action::AskNewNote(sub.rel.clone()));
                    ui.close();
                }
            });
        }
        for &i in &folder.notes {
            let name = &self.vault.notes[i].name;
            let resp = ui.selectable_label(self.current == Some(i), format!("📄 {name}"));
            if resp.clicked() {
                self.actions.push(Action::Open(i));
            }
            resp.context_menu(|ui| {
                if ui.button("Abrir").clicked() {
                    self.actions.push(Action::Open(i));
                    ui.close();
                }
                if !self.vault.read_only && ui.button("🗑 Mover pra lixeira").clicked() {
                    self.actions.push(Action::AskTrash(i));
                    ui.close();
                }
            });
        }
    }

    fn search_tab(&mut self, ui: &mut egui::Ui) {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut self.search_query)
                .hint_text("buscar…  (tag:x  path:pasta)")
                .desired_width(f32::INFINITY),
        );
        if self.focus_search {
            resp.request_focus();
            self.focus_search = false;
        }
        if resp.changed() {
            self.search_hits = if self.search_query.trim().chars().count() >= 2 {
                self.vault.search(&self.search_query, 500)
            } else {
                Vec::new()
            };
        }
        ui.label(RichText::new(format!("{} resultados", self.search_hits.len())).weak());
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut last_note = usize::MAX;
            for hit in &self.search_hits {
                if hit.note != last_note {
                    last_note = hit.note;
                    ui.add_space(4.0);
                    let name = &self.vault.notes[hit.note].name;
                    if ui.link(RichText::new(name).strong()).clicked() {
                        self.actions.push(Action::Open(hit.note));
                    }
                }
                if hit.line.is_some() {
                    let text: String = hit.text.chars().take(120).collect();
                    if ui.selectable_label(false, RichText::new(text).small()).clicked() {
                        self.actions.push(Action::Open(hit.note));
                    }
                }
            }
        });
    }

    fn tags_tab(&mut self, ui: &mut egui::Ui) {
        ui.add(
            egui::TextEdit::singleline(&mut self.tag_filter)
                .hint_text("filtrar tags…")
                .desired_width(f32::INFINITY),
        );
        let filter = self.tag_filter.to_lowercase();
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            for (tag, notes) in self.vault.tags() {
                if !filter.is_empty() && !tag.to_lowercase().contains(&filter) {
                    continue;
                }
                ui.horizontal(|ui| {
                    if ui.link(format!("#{tag}")).clicked() {
                        self.actions.push(Action::SearchFor(format!("tag:{tag}")));
                    }
                    ui.label(RichText::new(notes.len().to_string()).weak());
                });
            }
        });
    }

    fn right_panel(&mut self, ui: &mut egui::Ui) {
        let Some(idx) = self.current else {
            ui.label(RichText::new("Abra uma nota").weak());
            return;
        };
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let backlinks = self.vault.backlinks(idx);
            ui.heading(format!("Backlinks ({})", backlinks.len()));
            if backlinks.is_empty() {
                ui.label(RichText::new("Nenhuma nota aponta pra esta").weak());
            }
            for &b in backlinks {
                let n = &self.vault.notes[b];
                if ui.link(self.vault.display_name(b)).on_hover_text(&n.rel).clicked() {
                    self.actions.push(Action::Open(b));
                }
            }
            ui.add_space(12.0);
            let out = self.vault.outgoing(idx);
            ui.heading(format!("Links de saída ({})", out.len()));
            for (link, target) in out {
                match target {
                    Some(t) => {
                        if ui.link(link.display()).on_hover_text(&self.vault.notes[t].rel).clicked() {
                            self.actions.push(Action::Open(t));
                        }
                    }
                    None => {
                        let r = ui
                            .link(RichText::new(link.display()).color(Color32::from_rgb(220, 90, 90)))
                            .on_hover_text("Nota não existe. Clique pra criar.");
                        if r.clicked() && !self.vault.read_only {
                            self.actions.push(Action::CreateAndOpen {
                                folder: self.vault.new_note_folder(),
                                name: link.target.clone(),
                            });
                        }
                    }
                }
            }
            let tags = &self.vault.notes[idx].tags;
            if !tags.is_empty() {
                ui.add_space(12.0);
                ui.heading("Tags");
                ui.horizontal_wrapped(|ui| {
                    for t in tags {
                        if ui.link(format!("#{t}")).clicked() {
                            self.actions.push(Action::SearchFor(format!("tag:{t}")));
                        }
                    }
                });
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(&self.status).small());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(format!("{} notas", self.vault.notes.len())).small().weak());
                if self.current.is_some() {
                    ui.separator();
                    ui.label(
                        RichText::new(format!("{} palavras · {} caracteres", self.word_count, self.buffer.chars().count()))
                            .small()
                            .weak(),
                    );
                }
            });
        });
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        if self.current.is_none() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Ctrl+O abre uma nota · Ctrl+N cria uma nova · Ctrl+Shift+F busca no vault")
                        .weak()
                        .size(16.0),
                );
            });
            return;
        }
        if self.disk_conflict {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("⚠ Esta nota mudou no disco e você tem alterações não salvas.")
                        .color(Color32::from_rgb(230, 160, 40)),
                );
                if ui.button("Recarregar do disco (perde as suas)").clicked() {
                    self.actions.push(Action::ReloadFromDisk);
                }
                if ui.button("Manter a minha").clicked() {
                    self.disk_conflict = false;
                }
            });
            ui.separator();
        }
        match self.mode {
            Mode::Edit => self.editor(ui),
            Mode::Read => self.reader(ui),
            Mode::Split => {
                ui.columns(2, |cols| {
                    self.editor(&mut cols[0]);
                    self.reader(&mut cols[1]);
                });
            }
        }
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        ScrollArea::vertical()
            .id_salt("editor")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let resp = ui.add(
                    egui::TextEdit::multiline(&mut self.buffer)
                        .font(FontId::monospace(14.0))
                        .desired_width(f32::INFINITY)
                        .desired_rows(40)
                        .lock_focus(true)
                        .frame(egui::Frame::NONE)
                        .interactive(!self.vault.read_only),
                );
                if resp.changed() {
                    self.dirty = true;
                    self.preview_stale = true;
                    self.word_count = count_words(&self.buffer);
                }
            });
    }

    fn reader(&mut self, ui: &mut egui::Ui) {
        let Some(idx) = self.current else { return };
        if self.preview_stale || self.preview.is_none() {
            let p = markdown::to_preview(&self.vault, idx, &self.buffer);
            self.md_cache.link_hooks_clear();
            for h in &p.hooks {
                self.md_cache.add_link_hook(h.clone());
            }
            self.preview = Some(p);
            self.preview_stale = false;
        }
        let (yaml, _) = parse::split_frontmatter(&self.buffer);
        let fm = yaml.map(parse::parse_frontmatter);

        ScrollArea::vertical()
            .id_salt("reader")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // largura de leitura confortável, centralizada (readableLineLength do Obsidian)
                let avail = ui.available_width();
                let width = avail.min(780.0);
                let pad = ((avail - width) / 2.0).max(0.0);
                ui.horizontal_top(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.label(RichText::new(&self.vault.notes[idx].name).size(26.0).strong());
                        if let Some(fm) = fm.filter(|f| !f.fields.is_empty()) {
                            egui::CollapsingHeader::new(RichText::new("Propriedades").weak())
                                .default_open(true)
                                .show(ui, |ui| {
                                    egui::Grid::new("props").num_columns(2).striped(true).show(ui, |ui| {
                                        for (k, v) in &fm.fields {
                                            ui.label(RichText::new(k).weak());
                                            ui.label(v);
                                            ui.end_row();
                                        }
                                    });
                                });
                        }
                        ui.add_space(8.0);
                        if let Some(p) = &self.preview {
                            CommonMarkViewer::new()
                                .alerts(self.alerts.clone())
                                .max_image_width(Some(width as usize))
                                .enable_scroll_to_heading(true)
                                .show(ui, &mut self.md_cache, &p.markdown);
                        }
                    });
                });
            });

        // clique num link interno?
        let clicked = self
            .md_cache
            .link_hooks()
            .iter()
            .find(|(_, v)| **v)
            .map(|(k, _)| k.clone());
        if let Some(dest) = clicked {
            self.md_cache.link_hooks_mut().insert(dest.clone(), false);
            if let Some(n) = dest.strip_prefix(markdown::NOTE_SCHEME).and_then(|n| n.parse().ok()) {
                self.actions.push(Action::Open(n));
            } else if let Some(name) = dest.strip_prefix(markdown::MISSING_SCHEME) {
                if self.vault.read_only {
                    self.status = format!("A nota \"{name}\" não existe");
                } else {
                    self.actions.push(Action::CreateAndOpen {
                        folder: self.vault.new_note_folder(),
                        name: name.to_string(),
                    });
                }
            } else if let Some(tag) = dest.strip_prefix(markdown::TAG_SCHEME) {
                self.actions.push(Action::SearchFor(format!("tag:{tag}")));
            }
        }
    }

    // ---------------------------------------------------------------- janelas modais

    fn switcher_ui(&mut self, ctx: &egui::Context) {
        let Some(sw) = &mut self.switcher else { return };
        let mut open: Option<usize> = None;
        let mut create: Option<String> = None;

        // pontua as notas pelo caminho (sem .md), com bônus quando bate no nome
        let query = sw.query.trim().to_string();
        let matches: Vec<usize> = if query.is_empty() {
            (0..self.vault.notes.len().min(50)).collect()
        } else {
            let mut m: Vec<(i64, usize)> = self
                .vault
                .notes
                .iter()
                .enumerate()
                .filter_map(|(i, n)| {
                    let key = n.rel.strip_suffix(".md").unwrap_or(&n.rel);
                    self.matcher.fuzzy_match(key, &query).map(|s| {
                        let bonus = self.matcher.fuzzy_match(&n.name, &query).unwrap_or(0);
                        (s + bonus, i)
                    })
                })
                .collect();
            m.sort_by_key(|x| std::cmp::Reverse(x.0));
            m.into_iter().take(50).map(|(_, i)| i).collect()
        };
        let can_create = !self.vault.read_only && !query.is_empty();
        let total = matches.len() + usize::from(can_create);

        let resp = egui::Modal::new(Id::unique("switcher")).show(ctx, |ui| {
            ui.set_width(620.0);
            let edit = ui.add(
                egui::TextEdit::singleline(&mut sw.query)
                    .hint_text("Abrir nota…")
                    .desired_width(f32::INFINITY)
                    .font(TextStyle::Heading),
            );
            if sw.just_opened {
                edit.request_focus();
                sw.just_opened = false;
            }
            if edit.changed() {
                sw.selected = 0;
            }
            ui.input(|i| {
                if i.key_pressed(Key::ArrowDown) && total > 0 {
                    sw.selected = (sw.selected + 1) % total;
                }
                if i.key_pressed(Key::ArrowUp) && total > 0 {
                    sw.selected = (sw.selected + total - 1) % total;
                }
            });
            let enter = ui.input(|i| i.key_pressed(Key::Enter));
            ui.separator();
            ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                for (pos, i) in matches.iter().enumerate() {
                    let n = &self.vault.notes[*i];
                    let selected = pos == sw.selected;
                    let r = ui.selectable_label(selected, format!("{}    {}", n.name, n.folder()));
                    if selected {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() || (enter && selected) {
                        open = Some(*i);
                    }
                }
                if can_create {
                    let selected = sw.selected == matches.len();
                    let r = ui.selectable_label(
                        selected,
                        RichText::new(format!("➕ Criar nota \"{query}\"")).color(ACCENT),
                    );
                    if r.clicked() || (enter && selected) {
                        create = Some(query.clone());
                    }
                }
            });
        });
        if let Some(i) = open {
            self.actions.push(Action::Open(i));
            self.switcher = None;
        } else if let Some(name) = create {
            self.actions.push(Action::CreateAndOpen { folder: self.vault.new_note_folder(), name });
            self.switcher = None;
        } else if resp.should_close() {
            self.switcher = None;
        }
    }

    fn new_note_ui(&mut self, ctx: &egui::Context) {
        let Some((folder, name)) = &mut self.new_note else { return };
        let mut done = false;
        let mut cancel = false;
        let resp = egui::Modal::new(Id::unique("new_note")).show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Nova nota");
            let shown = if folder.is_empty() { "/" } else { folder.as_str() };
            ui.label(RichText::new(format!("em: {shown}")).weak());
            let r = ui.add(egui::TextEdit::singleline(name).hint_text("Nome da nota").desired_width(f32::INFINITY));
            r.request_focus();
            if ui.input(|i| i.key_pressed(Key::Enter)) && !name.trim().is_empty() {
                done = true;
            }
            ui.horizontal(|ui| {
                if ui.button("Criar").clicked() && !name.trim().is_empty() {
                    done = true;
                }
                if ui.button("Cancelar").clicked() {
                    cancel = true;
                }
            });
        });
        if done {
            if let Some((folder, name)) = self.new_note.take() {
                self.actions.push(Action::CreateAndOpen { folder, name });
            }
        } else if cancel || resp.should_close() {
            self.new_note = None;
        }
    }

    fn confirm_trash_ui(&mut self, ctx: &egui::Context) {
        let Some(i) = self.confirm_trash else { return };
        let rel = self.vault.notes.get(i).map(|n| n.rel.clone()).unwrap_or_default();
        let mut choice = None;
        let resp = egui::Modal::new(Id::unique("trash")).show(ctx, |ui| {
            ui.heading("Mover pra lixeira?");
            ui.label(format!("{rel}\n\nVai pra .trash/ do vault (dá pra recuperar)."));
            ui.horizontal(|ui| {
                if ui.button("🗑 Mover").clicked() {
                    choice = Some(true);
                }
                if ui.button("Cancelar").clicked() {
                    choice = Some(false);
                }
            });
        });
        if choice == Some(true) {
            self.actions.push(Action::Trash(i));
            self.confirm_trash = None;
        } else if choice == Some(false) || resp.should_close() {
            self.confirm_trash = None;
        }
    }

    fn unsaved_ui(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.pending.clone() else { return };
        #[derive(PartialEq)]
        enum Choice {
            Save,
            Discard,
            Cancel,
        }
        let mut choice = None;
        let resp = egui::Modal::new(Id::unique("unsaved")).show(ctx, |ui| {
            ui.heading("Alterações não salvas");
            let name = self.current.map(|i| self.vault.notes[i].name.clone()).unwrap_or_default();
            ui.label(format!("\"{name}\" tem alterações que não foram salvas."));
            ui.horizontal(|ui| {
                if !self.vault.read_only && ui.button("💾 Salvar").clicked() {
                    choice = Some(Choice::Save);
                }
                if ui.button("Descartar").clicked() {
                    choice = Some(Choice::Discard);
                }
                if ui.button("Cancelar").clicked() {
                    choice = Some(Choice::Cancel);
                }
            });
        });
        let choice = match choice {
            Some(c) => c,
            None if resp.should_close() => Choice::Cancel,
            None => return,
        };
        self.pending = None;
        if choice == Choice::Cancel {
            return;
        }
        if choice == Choice::Save && !self.save() {
            return; // falhou ao salvar: não segue
        }
        self.dirty = false;
        match pending {
            Pending::Open(i, hist) => self.open_now(i, hist, ctx),
            Pending::Quit => {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }
}

impl eframe::App for RustsidianApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // fechar a janela com nota não salva pergunta antes
        if ctx.input(|i| i.viewport().close_requested()) && self.dirty && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.pending = Some(Pending::Quit);
        }

        self.shortcuts(&ctx);
        self.check_disk(&ctx);

        egui::Panel::top("top").show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        egui::Panel::left("left")
            .resizable(true)
            .default_size(280.0)
            .size_range(180.0..=600.0)
            .show(ui, |ui| self.left_panel(ui));
        if self.show_right {
            egui::Panel::right("right")
                .resizable(true)
                .default_size(250.0)
                .size_range(160.0..=500.0)
                .show(ui, |ui| self.right_panel(ui));
        }
        egui::CentralPanel::default().show(ui, |ui| self.central(ui));

        self.switcher_ui(&ctx);
        self.new_note_ui(&ctx);
        self.confirm_trash_ui(&ctx);
        self.unsaved_ui(&ctx);

        self.apply_actions(&ctx);

        // acorda de vez em quando pra checar mudanças no disco, mesmo parado
        ctx.request_repaint_after(DISK_CHECK_EVERY);
    }
}

fn count_words(s: &str) -> usize {
    s.split_whitespace().count()
}

fn setup_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.visuals.selection.bg_fill = ACCENT.linear_multiply(0.6);
        style.visuals.hyperlink_color = Color32::from_rgb(167, 139, 250);
        style.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        style.text_styles.insert(TextStyle::Heading, FontId::proportional(19.0));
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
    });
}

/// Callouts no estilo do Obsidian (o core já normaliza os apelidos: tldr, faq, error...).
fn obsidian_callouts() -> AlertBundle {
    let a = |id: &str, name: &str, icon: char, rgb: (u8, u8, u8)| Alert {
        accent_color: Color32::from_rgb(rgb.0, rgb.1, rgb.2),
        icon,
        identifier: id.to_string(),
        identifier_rendered: name.to_string(),
    };
    AlertBundle::from_alerts(vec![
        a("NOTE", "Nota", '✏', (68, 138, 255)),
        a("ABSTRACT", "Resumo", '📋', (0, 176, 255)),
        a("INFO", "Info", 'ℹ', (68, 138, 255)),
        a("TODO", "A fazer", '☑', (68, 138, 255)),
        a("TIP", "Dica", '🔥', (0, 191, 165)),
        a("SUCCESS", "Sucesso", '✔', (8, 185, 78)),
        a("QUESTION", "Pergunta", '❓', (236, 117, 0)),
        a("WARNING", "Atenção", '⚠', (236, 117, 0)),
        a("FAILURE", "Falha", '✖', (233, 49, 71)),
        a("DANGER", "Perigo", '⚡', (233, 49, 71)),
        a("BUG", "Bug", '🐛', (233, 49, 71)),
        a("EXAMPLE", "Exemplo", '📑', (120, 82, 238)),
        a("QUOTE", "Citação", '❝', (158, 158, 158)),
    ])
}
