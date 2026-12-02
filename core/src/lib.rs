//! Núcleo do Rustsidian: tudo que não é interface.
//!
//! O vault é só uma pasta de arquivos `.md`. Este crate lê essa pasta, entende a sintaxe
//! do Obsidian (wikilinks, embeds, tags, frontmatter) e monta os índices (links, backlinks,
//! tags). Não depende de nenhum framework de UI, então pode ser reaproveitado por outra
//! interface (egui hoje, Tauri ou TUI amanhã).

pub mod markdown;
pub mod parse;
pub mod vault;

pub use parse::{Frontmatter, Link};
pub use vault::{Note, SearchHit, Vault};
