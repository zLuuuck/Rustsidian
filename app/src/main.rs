//! Rustsidian: editor de notas Markdown leve, compatível com vaults do Obsidian.
//!
//! Uso:
//!   rustsidian [--read-only] [PASTA_DO_VAULT]
//!   rustsidian --stats PASTA_DO_VAULT      (mede o carregamento e sai)
//!
//! Sem pasta, usa a última aberta (~/.config/rustsidian/config.txt) ou pergunta.

mod app;
mod fonts;
mod highlight;

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};
use rustsidian_core::Vault;

/// Configuração mínima, em texto puro, fora do vault.
#[derive(Default, Clone)]
pub struct Config {
    pub vault: Option<PathBuf>,
    /// Notas abertas nas abas (caminho relativo ao vault), na ordem.
    pub tabs: Vec<String>,
    pub active: usize,
}

impl Config {
    fn path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("rustsidian").join("config.txt")
    }

    pub fn load() -> Self {
        let mut cfg = Self::default();
        if let Ok(text) = fs::read_to_string(Self::path()) {
            for line in text.lines() {
                if let Some(v) = line.strip_prefix("vault=") {
                    cfg.vault = Some(PathBuf::from(v));
                } else if let Some(v) = line.strip_prefix("tab=").or_else(|| line.strip_prefix("last=")) {
                    cfg.tabs.push(v.to_string());
                } else if let Some(v) = line.strip_prefix("active=") {
                    cfg.active = v.parse().unwrap_or(0);
                }
            }
        }
        cfg
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let mut out = String::new();
        if let Some(v) = &self.vault {
            out.push_str(&format!("vault={}\n", v.display()));
        }
        for t in &self.tabs {
            out.push_str(&format!("tab={t}\n"));
        }
        out.push_str(&format!("active={}\n", self.active));
        let _ = fs::write(path, out);
    }
}

fn stats(path: PathBuf) -> Result<()> {
    let t = Instant::now();
    let vault = Vault::open(&path, true)?;
    let load = t.elapsed();
    let links: usize = vault.notes.iter().map(|n| n.links.len()).sum();
    let bytes: usize = vault.notes.iter().map(|n| n.content.len()).sum();
    let t = Instant::now();
    let hits = vault.search("obsidian", 10_000).len();
    let search = t.elapsed();
    let t = Instant::now();
    let tree = vault.tree();
    let tree_t = t.elapsed();
    println!("notas: {}  anexos: {}  pastas: {}", vault.notes.len(), vault.attachments.len(), vault.dirs.len());
    println!("links: {links}  tags distintas: {}  texto: {:.1} MB", vault.tags().len(), bytes as f64 / 1e6);
    println!("carregar+indexar: {load:.2?}");
    println!("busca 'obsidian': {hits} linhas em {search:.2?}");
    println!("árvore: {} notas em {tree_t:.2?}", tree.count);
    println!("pasta de notas novas: {:?}", vault.new_note_folder());
    Ok(())
}

fn main() -> Result<()> {
    let mut read_only = false;
    let mut stats_mode = false;
    let mut path_arg = None;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--read-only" | "-r" => read_only = true,
            "--stats" => stats_mode = true,
            "-h" | "--help" => {
                println!("uso: rustsidian [--read-only] [PASTA_DO_VAULT]\n     rustsidian --stats PASTA_DO_VAULT");
                return Ok(());
            }
            other => path_arg = Some(PathBuf::from(other)),
        }
    }

    if stats_mode {
        return stats(path_arg.context("--stats precisa da pasta do vault")?);
    }

    let mut config = Config::load();
    let vault_path = match path_arg.or_else(|| config.vault.clone().filter(|p| p.is_dir())) {
        Some(p) => p,
        None => match rfd::FileDialog::new().set_title("Escolha a pasta do vault").pick_folder() {
            Some(p) => p,
            None => return Ok(()),
        },
    };
    let vault_path = vault_path.canonicalize().unwrap_or(vault_path);
    if config.vault.as_ref() != Some(&vault_path) {
        config.vault = Some(vault_path.clone());
        config.tabs.clear();
        config.active = 0;
        config.save();
    }

    let vault = Vault::open(&vault_path, read_only)
        .with_context(|| format!("abrindo o vault {}", vault_path.display()))?;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Rustsidian")
            .with_app_id("rustsidian")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([600.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Rustsidian",
        options,
        Box::new(move |cc| Ok(Box::new(app::RustsidianApp::new(cc, vault, config)))),
    )
    .map_err(|e| anyhow::anyhow!("erro na janela: {e}"))
}
