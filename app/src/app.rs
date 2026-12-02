//! Interface egui do Rustsidian.
//!
//! Padrão: a UI nunca altera o vault no meio do desenho. Cada clique vira uma `Action`
//! que é aplicada no fim do frame (`apply_actions`). Isso evita brigar com o borrow
//! checker e mantém os índices das notas consistentes.
//!
//! As abas guardam o *caminho* da nota (não o índice), porque os índices mudam
//! quando o vault é relido, uma nota é criada, renomeada ou vai pra lixeira.

use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use egui::text::LayoutJob;
use egui::{
    Align, Color32, CornerRadius, FontId, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers,
    Response, RichText, ScrollArea, Stroke, TextStyle, ViewportCommand,
};
use egui_commonmark::{Alert, AlertBundle, CommonMarkCache, CommonMarkViewer};
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use rustsidian_core::markdown::{self, Preview};
use rustsidian_core::vault::Folder;
use rustsidian_core::{SearchHit, Vault, parse};

use crate::Config;
use crate::highlight::{Highlighter, Palette};

const ACCENT: Color32 = Color32::from_rgb(138, 92, 245); // roxo do Obsidian
const WARN: Color32 = Color32::from_rgb(230, 160, 40);
const BROKEN: Color32 = Color32::from_rgb(220, 90, 90);
const DISK_CHECK_EVERY: Duration = Duration::from_millis(1500);
const READABLE_WIDTH: f32 = 760.0;
const EDITOR_SIZE: f32 = 16.0;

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

/// Uma aba. `rel = None` é uma aba vazia.
#[derive(Default)]
struct Tab {
    rel: Option<String>,
    buffer: String,
    dirty: bool,
    words: usize,
    back: Vec<String>,
    forward: Vec<String>,
    /// mudou no disco enquanto havia alteração local
    conflict: bool,
}

impl Tab {
    fn title(&self) -> String {
        let name = self
            .rel
            .as_deref()
            .map(|r| r.rsplit('/').next().unwrap_or(r).trim_end_matches(".md").to_string())
            .unwrap_or_else(|| "Nova aba".into());
        if self.dirty { format!("● {name}") } else { name }
    }
}

enum Action {
    Open(usize),
    OpenNewTab(usize),
    SwitchTab(usize),
    CloseTab(usize),
    NewTab,
    Save,
    Back,
    Forward,
    AskNewNote(String),
    CreateAndOpen { folder: String, name: String },
    AskRename(usize),
    Rename(usize, String),
    AskTrash(usize),
    Trash(usize),
    SearchFor(String),
    Rescan,
    ReloadFromDisk,
}

/// O que fazer depois que o usuário decidir sobre alterações não salvas.
#[derive(Clone)]
enum Pending {
    /// Abrir a nota na aba ativa (que está suja).
    Open(usize, bool),
    CloseTab(usize),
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

    tabs: Vec<Tab>,
    active: usize,
    mode: Mode,

    preview: Option<Preview>,
    preview_stale: bool,
    md_cache: CommonMarkCache,
    alerts: AlertBundle,
    variable_font: bool,
    /// cache do destaque do editor: (hash do texto, modo escuro, job)
    hl_cache: Option<(u64, bool, LayoutJob)>,

    left_tab: LeftTab,
    show_left: bool,
    show_right: bool,
    search_query: String,
    search_hits: Vec<SearchHit>,
    focus_search: bool,
    tag_filter: String,
    /// caminho da nota pra revelar na árvore (abre as pastas e rola até ela)
    reveal: Option<(String, u8)>,

    switcher: Option<Switcher>,
    new_note: Option<(String, String)>,
    rename: Option<(usize, String, bool)>,
    confirm_trash: Option<usize>,
    pending: Option<Pending>,
    allow_close: bool,

    matcher: SkimMatcherV2,
    actions: Vec<Action>,
    status: String,
    last_disk_check: Instant,
    was_focused: bool,
}

impl RustsidianApp {
    pub fn new(cc: &eframe::CreationContext<'_>, vault: Vault, config: Config) -> Self {
        let variable_font = crate::fonts::setup(&cc.egui_ctx);
        setup_style(&cc.egui_ctx);
        let tree = vault.tree();
        let mut app = Self {
            status: format!("{} notas carregadas", vault.notes.len()),
            vault,
            config,
            tree,
            tabs: Vec::new(),
            active: 0,
            mode: Mode::Edit,
            preview: None,
            preview_stale: true,
            md_cache: CommonMarkCache::default(),
            alerts: obsidian_callouts(),
            variable_font,
            hl_cache: None,
            left_tab: LeftTab::Files,
            show_left: true,
            show_right: true,
            search_query: String::new(),
            search_hits: Vec::new(),
            focus_search: false,
            tag_filter: String::new(),
            reveal: None,
            switcher: None,
            new_note: None,
            rename: None,
            confirm_trash: None,
            pending: None,
            allow_close: false,
            matcher: SkimMatcherV2::default(),
            actions: Vec::new(),
            last_disk_check: Instant::now(),
            was_focused: true,
        };
        // restaura as abas da última sessão
        let saved = app.config.tabs.clone();
        for rel in saved {
            if let Some(i) = app.vault.index_of(&rel) {
                app.tabs.push(Tab::default());
                app.active = app.tabs.len() - 1;
                app.load_into_active(i, false, &cc.egui_ctx);
            }
        }
        if app.tabs.is_empty() {
            app.tabs.push(Tab::default());
        }
        app.active = app.config.active.min(app.tabs.len() - 1);
        app.after_tab_change(&cc.egui_ctx);
        app
    }

    // ---------------------------------------------------------------- estado

    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    /// Índice da nota da aba ativa.
    fn cur(&self) -> Option<usize> {
        self.tab().rel.as_deref().and_then(|r| self.vault.index_of(r))
    }

    fn any_dirty(&self) -> bool {
        self.tabs.iter().any(|t| t.dirty)
    }

    fn persist(&mut self) {
        self.config.tabs = self.tabs.iter().filter_map(|t| t.rel.clone()).collect();
        let before_active = self.tabs[..self.active].iter().filter(|t| t.rel.is_some()).count();
        self.config.active = before_active;
        self.config.save();
    }

    fn after_tab_change(&mut self, ctx: &egui::Context) {
        self.preview_stale = true;
        let title = match self.cur() {
            Some(i) => format!("{} — Rustsidian", self.vault.notes[i].name),
            None => "Rustsidian".into(),
        };
        ctx.send_viewport_cmd(ViewportCommand::Title(title));
        if let Some(rel) = self.tab().rel.clone() {
            self.reveal = Some((rel, 4));
        }
    }

    /// Carrega a nota `idx` na aba ativa (sem perguntar nada).
    fn load_into_active(&mut self, idx: usize, push_history: bool, ctx: &egui::Context) {
        if idx >= self.vault.notes.len() {
            return;
        }
        let note = &self.vault.notes[idx];
        let (rel, content) = (note.rel.clone(), note.content.clone());
        let tab = self.tab_mut();
        if push_history
            && let Some(old) = tab.rel.take()
            && old != rel
        {
            tab.back.push(old);
            tab.forward.clear();
        }
        tab.rel = Some(rel);
        tab.words = count_words(&content);
        tab.buffer = content;
        tab.dirty = false;
        tab.conflict = false;
        self.after_tab_change(ctx);
        self.persist();
    }

    fn tab_with(&self, idx: usize) -> Option<usize> {
        let rel = &self.vault.notes[idx].rel;
        self.tabs.iter().position(|t| t.rel.as_deref() == Some(rel))
    }

    fn open(&mut self, idx: usize, push_history: bool, ctx: &egui::Context) {
        if let Some(t) = self.tab_with(idx) {
            self.active = t;
            self.after_tab_change(ctx);
            self.persist();
            return;
        }
        if self.tab().dirty {
            self.pending = Some(Pending::Open(idx, push_history));
        } else {
            self.load_into_active(idx, push_history, ctx);
        }
    }

    fn open_new_tab(&mut self, idx: usize, ctx: &egui::Context) {
        if let Some(t) = self.tab_with(idx) {
            self.active = t;
            self.after_tab_change(ctx);
            return;
        }
        self.tabs.push(Tab::default());
        self.active = self.tabs.len() - 1;
        self.load_into_active(idx, false, ctx);
    }

    fn close_tab_now(&mut self, i: usize, ctx: &egui::Context) {
        if i >= self.tabs.len() {
            return;
        }
        self.tabs.remove(i);
        if self.tabs.is_empty() {
            self.tabs.push(Tab::default());
        }
        if self.active > i || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1).min(self.tabs.len() - 1);
        }
        self.after_tab_change(ctx);
        self.persist();
    }

    fn save_tab(&mut self, t: usize) -> bool {
        let Some(rel) = self.tabs[t].rel.clone() else { return true };
        if !self.tabs[t].dirty {
            return true;
        }
        let Some(idx) = self.vault.index_of(&rel) else {
            self.status = format!("Não achei {rel} no vault (foi apagada?)");
            return false;
        };
        match self.vault.save(idx, self.tabs[t].buffer.clone()) {
            Ok(()) => {
                self.tabs[t].dirty = false;
                self.tabs[t].conflict = false;
                self.preview_stale = true;
                self.status = format!("Salvo: {rel}");
                true
            }
            Err(e) => {
                self.status = format!("Erro ao salvar: {e:#}");
                false
            }
        }
    }

    /// Depois de reler/criar/renomear/apagar: atualiza árvore, busca e abas.
    fn after_structure_change(&mut self) {
        self.tree = self.vault.tree();
        for t in &mut self.tabs {
            let Some(rel) = t.rel.clone() else { continue };
            match self.vault.index_of(&rel) {
                None if !t.dirty => *t = Tab::default(),
                None => {}
                Some(i) if !t.dirty && t.buffer != self.vault.notes[i].content => {
                    t.buffer = self.vault.notes[i].content.clone();
                    t.words = count_words(&t.buffer);
                }
                Some(_) => {}
            }
        }
        self.search_hits = if self.search_query.trim().chars().count() >= 2 {
            self.vault.search(&self.search_query, 500)
        } else {
            Vec::new()
        };
        self.preview_stale = true;
    }

    fn apply_actions(&mut self, ctx: &egui::Context) {
        let actions = std::mem::take(&mut self.actions);
        for action in actions {
            match action {
                Action::Open(i) => self.open(i, true, ctx),
                Action::OpenNewTab(i) => self.open_new_tab(i, ctx),
                Action::SwitchTab(i) => {
                    if i < self.tabs.len() {
                        self.active = i;
                        self.after_tab_change(ctx);
                        self.persist();
                    }
                }
                Action::CloseTab(i) => {
                    if self.tabs.get(i).is_some_and(|t| t.dirty) {
                        self.active = i;
                        self.pending = Some(Pending::CloseTab(i));
                    } else {
                        self.close_tab_now(i, ctx);
                    }
                }
                Action::NewTab => {
                    self.tabs.push(Tab::default());
                    self.active = self.tabs.len() - 1;
                    self.after_tab_change(ctx);
                    self.switcher = Some(Switcher { query: String::new(), selected: 0, just_opened: true });
                }
                Action::Save => {
                    self.save_tab(self.active);
                }
                Action::Back | Action::Forward => {
                    let back = matches!(action, Action::Back);
                    let tab = self.tab_mut();
                    let target = if back { tab.back.pop() } else { tab.forward.pop() };
                    if let Some(rel) = target
                        && let Some(i) = self.vault.index_of(&rel)
                    {
                        if self.tab().dirty {
                            self.status = "Salve (Ctrl+S) antes de navegar".into();
                            let tab = self.tab_mut();
                            if back { tab.back.push(rel) } else { tab.forward.push(rel) }
                        } else {
                            if let Some(cur) = self.tab().rel.clone() {
                                let tab = self.tab_mut();
                                if back { tab.forward.push(cur) } else { tab.back.push(cur) }
                            }
                            self.load_into_active(i, false, ctx);
                        }
                    }
                }
                Action::AskNewNote(folder) => {
                    if self.vault.read_only {
                        self.status = "Modo somente leitura: não dá pra criar nota".into();
                    } else {
                        self.new_note = Some((folder, String::new()));
                    }
                }
                Action::CreateAndOpen { folder, name } => match self.vault.create_note(&folder, &name) {
                    Ok(i) => {
                        let rel = self.vault.notes[i].rel.clone();
                        self.after_structure_change();
                        if let Some(i) = self.vault.index_of(&rel) {
                            self.open(i, true, ctx);
                            if self.mode == Mode::Read {
                                self.mode = Mode::Edit;
                            }
                        }
                        self.status = format!("Criada: {rel}");
                    }
                    Err(e) => self.status = format!("Erro ao criar nota: {e:#}"),
                },
                Action::AskRename(i) => {
                    if self.vault.read_only {
                        self.status = "Modo somente leitura".into();
                    } else if let Some(n) = self.vault.notes.get(i) {
                        let rel = n.rel.strip_suffix(".md").unwrap_or(&n.rel).to_string();
                        self.rename = Some((i, rel, true));
                    }
                }
                Action::Rename(i, new_rel) => {
                    if self.any_dirty() {
                        self.status = "Salve as abas com alterações (●) antes de renomear".into();
                        continue;
                    }
                    let old = self.vault.notes[i].rel.clone();
                    match self.vault.rename_note(i, &new_rel) {
                        Ok((new, updated)) => {
                            for t in &mut self.tabs {
                                if t.rel.as_deref() == Some(old.as_str()) {
                                    t.rel = Some(new.clone());
                                }
                                for h in t.back.iter_mut().chain(t.forward.iter_mut()) {
                                    if *h == old {
                                        *h = new.clone();
                                    }
                                }
                            }
                            self.after_structure_change();
                            self.after_tab_change(ctx);
                            self.persist();
                            self.status = format!("Renomeada pra {new} · links atualizados em {updated} nota(s)");
                        }
                        Err(e) => self.status = format!("Erro ao renomear: {e:#}"),
                    }
                }
                Action::AskTrash(i) => self.confirm_trash = Some(i),
                Action::Trash(i) => {
                    let rel = self.vault.notes[i].rel.clone();
                    for t in &mut self.tabs {
                        if t.rel.as_deref() == Some(rel.as_str()) {
                            t.dirty = false; // o usuário confirmou: descarta
                        }
                    }
                    match self.vault.trash_note(i) {
                        Ok(()) => {
                            self.after_structure_change();
                            self.after_tab_change(ctx);
                            self.persist();
                            self.status = format!("Movida pra .trash: {rel}");
                        }
                        Err(e) => self.status = format!("Erro: {e:#}"),
                    }
                }
                Action::SearchFor(q) => {
                    self.show_left = true;
                    self.left_tab = LeftTab::Search;
                    self.search_query = q;
                    self.search_hits = self.vault.search(&self.search_query, 500);
                }
                Action::Rescan => match self.vault.rescan() {
                    Ok(()) => {
                        self.after_structure_change();
                        self.status = format!("Vault relido: {} notas", self.vault.notes.len());
                    }
                    Err(e) => self.status = format!("Erro ao reler: {e:#}"),
                },
                Action::ReloadFromDisk => {
                    if let Some(i) = self.cur()
                        && self.vault.reload_note(i).is_ok()
                    {
                        let content = self.vault.notes[i].content.clone();
                        let tab = self.tab_mut();
                        tab.words = count_words(&content);
                        tab.buffer = content;
                        tab.dirty = false;
                        tab.conflict = false;
                        self.preview_stale = true;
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
        if regained_focus && !self.any_dirty() {
            self.actions.push(Action::Rescan);
            return;
        }
        if self.last_disk_check.elapsed() < DISK_CHECK_EVERY {
            return;
        }
        self.last_disk_check = Instant::now();
        if let Some(i) = self.cur()
            && self.vault.changed_on_disk(i)
        {
            if self.tab().dirty {
                self.tab_mut().conflict = true;
            } else {
                self.actions.push(Action::ReloadFromDisk);
            }
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let cmd = |k| KeyboardShortcut::new(Modifiers::COMMAND, k);
        let cmd_shift = |k| KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::SHIFT, k);
        let alt = |k| KeyboardShortcut::new(Modifiers::ALT, k);
        let plain = |k| KeyboardShortcut::new(Modifiers::NONE, k);
        let n_tabs = self.tabs.len();
        let cur = self.cur();
        let new_folder = self.vault.new_note_folder();
        ctx.input_mut(|i| {
            let mut push = |a| self.actions.push(a);
            if i.consume_shortcut(&cmd(Key::S)) {
                push(Action::Save);
            }
            if i.consume_shortcut(&cmd(Key::N)) {
                push(Action::AskNewNote(new_folder.clone()));
            }
            if i.consume_shortcut(&cmd(Key::T)) {
                push(Action::NewTab);
            }
            if i.consume_shortcut(&cmd(Key::W)) {
                push(Action::CloseTab(self.active));
            }
            if i.consume_shortcut(&cmd_shift(Key::Tab)) {
                push(Action::SwitchTab((self.active + n_tabs - 1) % n_tabs));
            }
            if i.consume_shortcut(&cmd(Key::Tab)) {
                push(Action::SwitchTab((self.active + 1) % n_tabs));
            }
            if i.consume_shortcut(&alt(Key::ArrowLeft)) {
                push(Action::Back);
            }
            if i.consume_shortcut(&alt(Key::ArrowRight)) {
                push(Action::Forward);
            }
            if i.consume_shortcut(&plain(Key::F5)) {
                push(Action::Rescan);
            }
            if let Some(c) = cur
                && i.consume_shortcut(&plain(Key::F2))
            {
                push(Action::AskRename(c));
            }
            if i.consume_shortcut(&cmd(Key::O)) || i.consume_shortcut(&cmd(Key::P)) {
                self.switcher = Some(Switcher { query: String::new(), selected: 0, just_opened: true });
            }
            if i.consume_shortcut(&cmd(Key::E)) {
                self.mode = if self.mode == Mode::Read { Mode::Edit } else { Mode::Read };
            }
            if i.consume_shortcut(&cmd_shift(Key::F)) {
                self.show_left = true;
                self.left_tab = LeftTab::Search;
                self.focus_search = true;
            }
            if i.consume_shortcut(&cmd(Key::Backslash)) {
                self.show_left = !self.show_left;
            }
        });
    }

    /// Clique normal abre na aba atual; Ctrl+clique ou botão do meio abre em aba nova.
    fn open_on_click(&mut self, ui: &egui::Ui, resp: &Response, idx: usize) {
        let ctrl = ui.input(|i| i.modifiers.command);
        if resp.middle_clicked() || (resp.clicked() && ctrl) {
            self.actions.push(Action::OpenNewTab(idx));
        } else if resp.clicked() {
            self.actions.push(Action::Open(idx));
        }
    }

    // ---------------------------------------------------------------- painéis

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.add(egui::Button::new("☰").frame(false)).on_hover_text("Barra lateral (Ctrl+\\)").clicked() {
                self.show_left = !self.show_left;
            }
            let (can_back, can_fwd) = (!self.tab().back.is_empty(), !self.tab().forward.is_empty());
            if ui.add_enabled(can_back, egui::Button::new("⬅").frame(false)).on_hover_text("Voltar (Alt+←)").clicked() {
                self.actions.push(Action::Back);
            }
            if ui.add_enabled(can_fwd, egui::Button::new("➡").frame(false)).on_hover_text("Avançar (Alt+→)").clicked() {
                self.actions.push(Action::Forward);
            }
            ui.add_space(6.0);
            self.tab_strip(ui);
        });
    }

    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        let right_w = 290.0;
        let strip_w = (ui.available_width() - right_w).max(120.0);
        ui.allocate_ui(egui::vec2(strip_w, ui.spacing().interact_size.y + 6.0), |ui| {
            ScrollArea::horizontal().id_salt("tabs").show(ui, |ui| {
                ui.horizontal(|ui| {
                    for i in 0..self.tabs.len() {
                        let active = i == self.active;
                        let fill = if active { ui.visuals().widgets.active.weak_bg_fill } else { Color32::TRANSPARENT };
                        Frame::new()
                            .fill(fill)
                            .corner_radius(CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 })
                            .inner_margin(Margin::symmetric(8, 3))
                            .show(ui, |ui| {
                                let title = self.tabs[i].title();
                                let text = if active { RichText::new(title).strong() } else { RichText::new(title).weak() };
                                let r = ui.add(egui::Label::new(text).sense(egui::Sense::click()).truncate());
                                if let Some(rel) = &self.tabs[i].rel {
                                    r.clone().on_hover_text(rel);
                                }
                                if r.clicked() {
                                    self.actions.push(Action::SwitchTab(i));
                                }
                                if r.middle_clicked() {
                                    self.actions.push(Action::CloseTab(i));
                                }
                                if ui.add(egui::Button::new(RichText::new("×").weak()).frame(false).small()).clicked() {
                                    self.actions.push(Action::CloseTab(i));
                                }
                            });
                    }
                    if ui.add(egui::Button::new("+").frame(false)).on_hover_text("Nova aba (Ctrl+T)").clicked() {
                        self.actions.push(Action::NewTab);
                    }
                });
            });
        });
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
            ui.toggle_value(&mut self.show_right, "🔗").on_hover_text("Painel de links");
            ui.separator();
            ui.selectable_value(&mut self.mode, Mode::Split, "↔").on_hover_text("Editor e leitura lado a lado");
            ui.selectable_value(&mut self.mode, Mode::Read, "📖").on_hover_text("Leitura (Ctrl+E)");
            ui.selectable_value(&mut self.mode, Mode::Edit, "✏").on_hover_text("Edição (Ctrl+E)");
            ui.separator();
            if self.vault.read_only {
                ui.label(RichText::new("SOMENTE LEITURA").color(WARN).small().strong());
            } else if ui.add_enabled(self.tab().dirty, egui::Button::new("💾")).on_hover_text("Salvar (Ctrl+S)").clicked() {
                self.actions.push(Action::Save);
            }
        });
    }

    fn left_panel(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.left_tab, LeftTab::Files, "📁").on_hover_text("Arquivos");
            ui.selectable_value(&mut self.left_tab, LeftTab::Search, "🔍").on_hover_text("Busca (Ctrl+Shift+F)");
            ui.selectable_value(&mut self.left_tab, LeftTab::Tags, "🏷").on_hover_text("Tags");
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new("🔄").frame(false)).on_hover_text("Reler o vault (F5)").clicked() {
                    self.actions.push(Action::Rescan);
                }
                if ui.add(egui::Button::new("📝").frame(false)).on_hover_text("Nova nota (Ctrl+N)").clicked() {
                    self.actions.push(Action::AskNewNote(self.vault.new_note_folder()));
                }
            });
        });
        ui.separator();
        match self.left_tab {
            LeftTab::Files => self.files_tab(ui),
            LeftTab::Search => self.search_tab(ui),
            LeftTab::Tags => self.tags_tab(ui),
        }
    }

    fn files_tab(&mut self, ui: &mut egui::Ui) {
        let vault_name = self
            .vault
            .root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        ui.label(RichText::new(format!("{vault_name}  ·  {} notas", self.tree.count)).small().weak());
        let tree = std::mem::take(&mut self.tree);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            self.folder_ui(ui, &tree);
        });
        self.tree = tree;
        if let Some((_, frames)) = &mut self.reveal {
            *frames = frames.saturating_sub(1);
            if *frames == 0 {
                self.reveal = None;
            }
        }
    }

    fn folder_ui(&mut self, ui: &mut egui::Ui, folder: &Folder) {
        let reveal = self.reveal.as_ref().map(|(r, _)| r.clone());
        let current = self.tab().rel.clone();
        for sub in &folder.folders {
            let mut header = egui::CollapsingHeader::new(
                RichText::new(format!("{}   {}", sub.name, sub.count)),
            )
            .id_salt(&sub.rel)
            .default_open(false);
            if reveal.as_deref().is_some_and(|r| r.starts_with(&format!("{}/", sub.rel))) {
                header = header.open(Some(true));
            }
            let resp = header.show(ui, |ui| self.folder_ui(ui, sub));
            resp.header_response.context_menu(|ui| {
                if ui.button("📝 Nova nota aqui").clicked() {
                    self.actions.push(Action::AskNewNote(sub.rel.clone()));
                    ui.close();
                }
            });
        }
        for &i in &folder.notes {
            let n = &self.vault.notes[i];
            let is_current = current.as_deref() == Some(n.rel.as_str());
            let resp = ui.selectable_label(is_current, &n.name);
            if reveal.as_deref() == Some(n.rel.as_str()) {
                resp.scroll_to_me(Some(Align::Center));
            }
            self.open_on_click(ui, &resp, i);
            resp.context_menu(|ui| {
                if ui.button("Abrir em nova aba").clicked() {
                    self.actions.push(Action::OpenNewTab(i));
                    ui.close();
                }
                if !self.vault.read_only {
                    if ui.button("✏ Renomear / mover…").clicked() {
                        self.actions.push(Action::AskRename(i));
                        ui.close();
                    }
                    if ui.button("🗑 Mover pra lixeira").clicked() {
                        self.actions.push(Action::AskTrash(i));
                        ui.close();
                    }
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
        ui.label(RichText::new(format!("{} resultados", self.search_hits.len())).small().weak());
        let hits = std::mem::take(&mut self.search_hits);
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut last_note = usize::MAX;
            for hit in &hits {
                if hit.note != last_note {
                    last_note = hit.note;
                    ui.add_space(6.0);
                    let r = ui.link(RichText::new(self.vault.display_name(hit.note)).strong());
                    self.open_on_click(ui, &r, hit.note);
                }
                if hit.line.is_some() {
                    let text: String = hit.text.chars().take(140).collect();
                    let r = ui.add(egui::Label::new(RichText::new(text).small().weak()).sense(egui::Sense::click()));
                    self.open_on_click(ui, &r, hit.note);
                }
            }
        });
        self.search_hits = hits;
    }

    fn tags_tab(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::TextEdit::singleline(&mut self.tag_filter).hint_text("filtrar tags…").desired_width(f32::INFINITY));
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
                    ui.label(RichText::new(notes.len().to_string()).small().weak());
                });
            }
        });
    }

    fn right_panel(&mut self, ui: &mut egui::Ui) {
        let Some(idx) = self.cur() else {
            ui.label(RichText::new("Abra uma nota").weak());
            return;
        };
        ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let backlinks = self.vault.backlinks(idx).to_vec();
            section_title(ui, &format!("Backlinks  {}", backlinks.len()));
            if backlinks.is_empty() {
                ui.label(RichText::new("Nenhuma nota aponta pra esta").small().weak());
            }
            for b in backlinks {
                let r = ui.link(self.vault.display_name(b)).on_hover_text(&self.vault.notes[b].rel);
                self.open_on_click(ui, &r, b);
            }
            ui.add_space(14.0);
            let out: Vec<(String, String, Option<usize>)> = self
                .vault
                .outgoing(idx)
                .into_iter()
                .map(|(l, t)| (l.display(), l.target.clone(), t))
                .collect();
            section_title(ui, &format!("Links de saída  {}", out.len()));
            for (display, target, resolved) in out {
                match resolved {
                    Some(t) => {
                        let r = ui.link(display).on_hover_text(&self.vault.notes[t].rel);
                        self.open_on_click(ui, &r, t);
                    }
                    None => {
                        let r = ui.link(RichText::new(display).color(BROKEN)).on_hover_text("Nota não existe. Clique pra criar.");
                        if r.clicked() && !self.vault.read_only {
                            self.actions.push(Action::CreateAndOpen { folder: self.vault.new_note_folder(), name: target });
                        }
                    }
                }
            }
            let tags = self.vault.notes[idx].tags.clone();
            if !tags.is_empty() {
                ui.add_space(14.0);
                section_title(ui, "Tags");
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
            ui.label(RichText::new(&self.status).small().weak());
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.label(RichText::new(format!("{} notas", self.vault.notes.len())).small().weak());
                let tab = self.tab();
                if tab.rel.is_some() {
                    ui.separator();
                    ui.label(
                        RichText::new(format!("{} palavras · {} caracteres", tab.words, tab.buffer.chars().count()))
                            .small()
                            .weak(),
                    );
                    if tab.dirty {
                        ui.separator();
                        ui.label(RichText::new("não salvo · Ctrl+S").small().color(WARN));
                    }
                }
            });
        });
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        if self.cur().is_none() {
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new("Ctrl+O abre uma nota  ·  Ctrl+N cria uma nova  ·  Ctrl+Shift+F busca no vault")
                        .weak()
                        .size(16.0),
                );
            });
            return;
        }
        if self.tab().conflict {
            ui.horizontal(|ui| {
                ui.label(RichText::new("⚠ Esta nota mudou no disco e você tem alterações não salvas.").color(WARN));
                if ui.button("Recarregar do disco (perde as suas)").clicked() {
                    self.actions.push(Action::ReloadFromDisk);
                }
                if ui.button("Manter a minha").clicked() {
                    self.tab_mut().conflict = false;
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

    /// Título da nota no topo (estilo "inline title" do Obsidian). Duplo clique renomeia.
    fn inline_title(&mut self, ui: &mut egui::Ui, idx: usize) {
        let name = self.vault.notes[idx].name.clone();
        let r = ui
            .add(egui::Label::new(RichText::new(name).size(28.0).strong()).sense(egui::Sense::click()))
            .on_hover_text("Duplo clique (ou F2) pra renomear / mover");
        if r.double_clicked() {
            self.actions.push(Action::AskRename(idx));
        }
        let folder = self.vault.notes[idx].folder().to_string();
        if !folder.is_empty() {
            ui.label(RichText::new(folder).small().weak());
        }
        ui.add_space(10.0);
    }

    fn editor(&mut self, ui: &mut egui::Ui) {
        let Some(idx) = self.cur() else { return };
        let dark = ui.visuals().dark_mode;
        let hl = Highlighter { size: EDITOR_SIZE, palette: Palette::new(dark), variable: self.variable_font };
        let read_only = self.vault.read_only;
        ScrollArea::vertical()
            .id_salt(("editor", self.active))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                centered_column(ui, |ui, width| {
                    self.inline_title(ui, idx);
                    let Self { tabs, active, hl_cache, .. } = self;
                    let tab = &mut tabs[*active];
                    let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap: f32| {
                        let text = buf.as_str();
                        let h = hash_str(text);
                        let job = match hl_cache {
                            Some((ch, cd, job)) if *ch == h && *cd == dark => job.clone(),
                            _ => {
                                let job = hl.job(text);
                                *hl_cache = Some((h, dark, job.clone()));
                                job
                            }
                        };
                        let mut job = job;
                        job.wrap.max_width = wrap;
                        ui.painter().layout_job(job)
                    };
                    let resp = ui.add(
                        egui::TextEdit::multiline(&mut tab.buffer)
                            .id_salt(("buffer", *active))
                            .desired_width(width)
                            .desired_rows(30)
                            .lock_focus(true)
                            .frame(Frame::NONE)
                            .interactive(!read_only)
                            .layouter(&mut layouter),
                    );
                    if resp.changed() {
                        tab.dirty = true;
                        tab.words = count_words(&tab.buffer);
                        self.preview_stale = true;
                    }
                });
            });
    }

    fn reader(&mut self, ui: &mut egui::Ui) {
        let Some(idx) = self.cur() else { return };
        if self.preview_stale || self.preview.is_none() {
            let p = markdown::to_preview(&self.vault, idx, &self.tab().buffer);
            self.md_cache.link_hooks_clear();
            for h in &p.hooks {
                self.md_cache.add_link_hook(h.clone());
            }
            self.preview = Some(p);
            self.preview_stale = false;
        }
        let (yaml, _) = parse::split_frontmatter(&self.tab().buffer);
        let fm = yaml.map(parse::parse_frontmatter);

        ScrollArea::vertical()
            .id_salt(("reader", self.active))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                centered_column(ui, |ui, width| {
                    self.inline_title(ui, idx);
                    if let Some(fm) = fm.filter(|f| !f.fields.is_empty()) {
                        egui::CollapsingHeader::new(RichText::new("Propriedades").weak())
                            .default_open(true)
                            .show(ui, |ui| {
                                egui::Grid::new("props").num_columns(2).spacing([18.0, 6.0]).show(ui, |ui| {
                                    for (k, v) in &fm.fields {
                                        ui.label(RichText::new(k).weak());
                                        self.property_value(ui, idx, v);
                                        ui.end_row();
                                    }
                                });
                            });
                        ui.add_space(8.0);
                    }
                    if let Some(p) = &self.preview {
                        CommonMarkViewer::new()
                            .alerts(self.alerts.clone())
                            .max_image_width(Some(width as usize))
                            .enable_scroll_to_heading(true)
                            .show(ui, &mut self.md_cache, &p.markdown);
                    }
                });
            });

        // clique num link interno?
        let clicked = self.md_cache.link_hooks().iter().find(|(_, v)| **v).map(|(k, _)| k.clone());
        if let Some(dest) = clicked {
            self.md_cache.link_hooks_mut().insert(dest.clone(), false);
            let new_tab = ui.input(|i| i.modifiers.command);
            if let Some(n) = dest.strip_prefix(markdown::NOTE_SCHEME).and_then(|n| n.parse().ok()) {
                self.actions.push(if new_tab { Action::OpenNewTab(n) } else { Action::Open(n) });
            } else if let Some(name) = dest.strip_prefix(markdown::MISSING_SCHEME) {
                if self.vault.read_only {
                    self.status = format!("A nota \"{name}\" não existe");
                } else {
                    self.actions.push(Action::CreateAndOpen { folder: self.vault.new_note_folder(), name: name.to_string() });
                }
            } else if let Some(tag) = dest.strip_prefix(markdown::TAG_SCHEME) {
                self.actions.push(Action::SearchFor(format!("tag:{tag}")));
            }
        }
    }

    /// Valor de propriedade: `[[links]]` viram clicáveis, o resto é texto.
    fn property_value(&mut self, ui: &mut egui::Ui, from: usize, value: &str) {
        let code = parse::code_ranges(value);
        let links = parse::parse_links(value, &code);
        if links.is_empty() {
            ui.label(value);
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for l in links {
                match self.vault.resolve(&l.target, Some(from)) {
                    Some(t) => {
                        let r = ui.link(l.display());
                        self.open_on_click(ui, &r, t);
                    }
                    None => {
                        ui.label(RichText::new(l.display()).color(BROKEN));
                    }
                }
            }
        });
    }

    // ---------------------------------------------------------------- janelas modais

    fn switcher_ui(&mut self, ctx: &egui::Context) {
        let Some(sw) = &mut self.switcher else { return };
        let mut open: Option<(usize, bool)> = None;
        let mut create: Option<String> = None;

        let query = sw.query.trim().to_string();
        let matches: Vec<usize> = if query.is_empty() {
            // sem texto: as notas das abas e as mais recentes primeiro
            let mut by_date: Vec<usize> = (0..self.vault.notes.len()).collect();
            by_date.sort_by_key(|i| std::cmp::Reverse(self.vault.notes[*i].modified));
            by_date.truncate(30);
            by_date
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
            ui.set_width(640.0);
            let edit = ui.add(
                egui::TextEdit::singleline(&mut sw.query)
                    .hint_text("Abrir nota…   (Enter abre · Ctrl+Enter em nova aba)")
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
            let (enter, ctrl) = ui.input(|i| (i.key_pressed(Key::Enter), i.modifiers.command));
            ui.add_space(4.0);
            if query.is_empty() {
                ui.label(RichText::new("Editadas recentemente").small().weak());
            }
            ScrollArea::vertical().max_height(440.0).show(ui, |ui| {
                for (pos, i) in matches.iter().enumerate() {
                    let n = &self.vault.notes[*i];
                    let selected = pos == sw.selected;
                    let r = ui.selectable_label(selected, RichText::new(&n.name)).on_hover_text(&n.rel);
                    if !n.folder().is_empty() {
                        ui.label(RichText::new(n.folder()).small().weak());
                    }
                    if selected {
                        r.scroll_to_me(None);
                    }
                    if r.clicked() || (enter && selected) {
                        open = Some((*i, ctrl || r.middle_clicked()));
                    }
                }
                if can_create {
                    let selected = sw.selected == matches.len();
                    let r = ui.selectable_label(selected, RichText::new(format!("➕ Criar nota \"{query}\"")).color(ACCENT));
                    if r.clicked() || (enter && selected) {
                        create = Some(query.clone());
                    }
                }
            });
        });
        if let Some((i, new_tab)) = open {
            self.actions.push(if new_tab { Action::OpenNewTab(i) } else { Action::Open(i) });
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
            ui.set_width(440.0);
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

    fn rename_ui(&mut self, ctx: &egui::Context) {
        let Some((idx, new_rel, first)) = &mut self.rename else { return };
        let idx = *idx;
        let old = self.vault.notes.get(idx).map(|n| n.rel.clone()).unwrap_or_default();
        let mut done = false;
        let mut cancel = false;
        let resp = egui::Modal::new(Id::unique("rename")).show(ctx, |ui| {
            ui.set_width(520.0);
            ui.heading("Renomear / mover nota");
            ui.label(RichText::new(format!("atual: {old}")).small().weak());
            ui.add_space(4.0);
            let r = ui.add(
                egui::TextEdit::singleline(new_rel)
                    .hint_text("pasta/Nome da nota")
                    .desired_width(f32::INFINITY),
            );
            if *first {
                r.request_focus();
                *first = false;
            }
            ui.label(
                RichText::new("Use / pra mudar de pasta. Os [[links]] pra esta nota são atualizados em todo o vault.")
                    .small()
                    .weak(),
            );
            if ui.input(|i| i.key_pressed(Key::Enter)) && !new_rel.trim().is_empty() {
                done = true;
            }
            ui.horizontal(|ui| {
                if ui.button("Renomear").clicked() && !new_rel.trim().is_empty() {
                    done = true;
                }
                if ui.button("Cancelar").clicked() {
                    cancel = true;
                }
            });
        });
        if done {
            if let Some((idx, new_rel, _)) = self.rename.take() {
                self.actions.push(Action::Rename(idx, new_rel));
            }
        } else if cancel || resp.should_close() {
            self.rename = None;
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
        let dirty_tabs: Vec<usize> = match &pending {
            Pending::Quit => (0..self.tabs.len()).filter(|t| self.tabs[*t].dirty).collect(),
            Pending::Open(..) => vec![self.active],
            Pending::CloseTab(t) => vec![*t],
        };
        let mut choice = None;
        let resp = egui::Modal::new(Id::unique("unsaved")).show(ctx, |ui| {
            ui.heading("Alterações não salvas");
            for t in &dirty_tabs {
                ui.label(format!("• {}", self.tabs[*t].title().trim_start_matches("● ")));
            }
            ui.add_space(6.0);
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
        for t in &dirty_tabs {
            if choice == Choice::Save && !self.save_tab(*t) {
                return; // falhou ao salvar: não segue
            }
            self.tabs[*t].dirty = false;
        }
        match pending {
            Pending::Open(i, hist) => self.load_into_active(i, hist, ctx),
            Pending::CloseTab(t) => self.close_tab_now(t, ctx),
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
        if ctx.input(|i| i.viewport().close_requested()) && self.any_dirty() && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.pending = Some(Pending::Quit);
        }

        self.shortcuts(&ctx);
        self.check_disk(&ctx);

        let side_fill = if ctx.global_style().visuals.dark_mode {
            Color32::from_rgb(24, 24, 24)
        } else {
            Color32::from_rgb(246, 246, 246)
        };
        let side_frame = Frame::new().fill(side_fill).inner_margin(Margin::symmetric(8, 6));

        egui::Panel::top("top")
            .frame(Frame::new().fill(side_fill).inner_margin(Margin::symmetric(8, 4)))
            .show(ui, |ui| self.top_bar(ui));
        egui::Panel::bottom("status")
            .frame(Frame::new().fill(side_fill).inner_margin(Margin::symmetric(10, 3)))
            .show(ui, |ui| self.status_bar(ui));
        if self.show_left {
            egui::Panel::left("left")
                .frame(side_frame)
                .resizable(true)
                .default_size(280.0)
                .size_range(180.0..=600.0)
                .show(ui, |ui| self.left_panel(ui));
        }
        if self.show_right {
            egui::Panel::right("right")
                .frame(side_frame)
                .resizable(true)
                .default_size(250.0)
                .size_range(160.0..=500.0)
                .show(ui, |ui| self.right_panel(ui));
        }
        egui::CentralPanel::default()
            .frame(Frame::central_panel(&ctx.global_style()).inner_margin(Margin::symmetric(16, 12)))
            .show(ui, |ui| self.central(ui));

        self.switcher_ui(&ctx);
        self.new_note_ui(&ctx);
        self.rename_ui(&ctx);
        self.confirm_trash_ui(&ctx);
        self.unsaved_ui(&ctx);

        self.apply_actions(&ctx);

        // acorda de vez em quando pra checar mudanças no disco, mesmo parado
        ctx.request_repaint_after(DISK_CHECK_EVERY);
    }
}

/// Coluna centralizada com largura de leitura confortável (`readableLineLength`).
fn centered_column(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui, f32)) {
    let avail = ui.available_width();
    let width = avail.min(READABLE_WIDTH);
    let pad = ((avail - width) / 2.0).max(0.0);
    ui.horizontal_top(|ui| {
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui, width);
        });
    });
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).small().strong().color(ui.visuals().weak_text_color()));
    ui.add_space(2.0);
}

fn hash_str(s: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn count_words(s: &str) -> usize {
    s.split_whitespace().count()
}

fn setup_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        style.text_styles.insert(TextStyle::Body, FontId::proportional(15.0));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        style.text_styles.insert(TextStyle::Heading, FontId::proportional(20.0));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        style.text_styles.insert(TextStyle::Monospace, FontId::monospace(14.0));
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        style.spacing.button_padding = egui::vec2(8.0, 3.0);
        style.visuals.selection.bg_fill = ACCENT.linear_multiply(0.55);
        style.visuals.selection.stroke = Stroke::new(1.0, ACCENT);
        style.visuals.hyperlink_color = Color32::from_rgb(167, 139, 250);
        style.visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);
        style.visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
        style.visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
        style.visuals.widgets.active.corner_radius = CornerRadius::same(6);
    });
    // tema escuro no tom do Obsidian
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        let v = &mut style.visuals;
        v.panel_fill = Color32::from_rgb(30, 30, 30);
        v.window_fill = Color32::from_rgb(38, 38, 38);
        v.extreme_bg_color = Color32::from_rgb(22, 22, 22);
        v.faint_bg_color = Color32::from_rgb(36, 36, 36);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, Color32::from_rgb(218, 218, 218));
        v.widgets.inactive.weak_bg_fill = Color32::from_rgb(42, 42, 42);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(52, 52, 52);
        v.widgets.active.weak_bg_fill = Color32::from_rgb(56, 52, 70);
        v.window_stroke = Stroke::new(1.0, Color32::from_rgb(54, 54, 54));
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
