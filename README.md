# Rustsidian

Editor de notas Markdown leve, nativo, em Rust + egui, que abre **vaults do Obsidian**
diretamente. O vault continua sendo uma pasta de `.md`: dá pra usar o Rustsidian e o
Obsidian ao mesmo tempo, sem migrar nada.

## Por quê

O Obsidian é Electron (um Chromium inteiro). O Rustsidian desenha a interface direto
na GPU via OpenGL, sem navegador embutido.

Medido no vault pessoal (1710 notas, 5954 links, 7,3 MB de texto), Fedora 44, build release:

| | Rustsidian |
|---|---|
| Carregar + indexar o vault | ~0,3 s |
| Busca no texto inteiro | ~20 ms |
| Memória própria (RssAnon) | ~46 MB |
| RSS total (com libs compartilhadas do Mesa) | ~110 MB |
| Binário | ~14 MB |

### Comparação com o Obsidian

Mesma máquina, mesmo vault, Obsidian 1.15 (Flatpak, com os plugins do vault), ~15 s após abrir:

| | Obsidian 1.15 | Rustsidian | Diferença |
|---|---|---|---|
| Processos | 7 (Electron: main, renderer, GPU, rede, zygotes) | 1 | |
| RSS somado | ~1.075 MB | ~110 MB | **~10× menos** |
| Pronto pra usar | vários segundos | ~1 s (0,3 s de indexação) | |

RSS somado superestima os dois (bibliotecas compartilhadas contam mais de uma vez), e
superestima mais o Obsidian, que tem 7 processos. Uma medição por PSS (divide as
bibliotecas compartilhadas de forma justa) está pendente.

## Rodar

```sh
cargo build --release
./target/release/rustsidian "/caminho/do/vault"          # normal
./target/release/rustsidian --read-only "/caminho/vault" # não grava nada
./target/release/rustsidian --stats "/caminho/do/vault"  # mede e sai
```

Sem argumento, abre o último vault (guardado em `~/.config/rustsidian/config.txt`)
ou pergunta a pasta.

## O que já funciona

- Árvore de pastas com contagem de notas (o plugin *file-explorer-note-count*)
- Editor, modo leitura e modo dividido (editor + preview ao vivo)
- `[[wikilinks]]` com `#seção` e `|alias`, clicáveis; link quebrado em vermelho, clique cria a nota
- Backlinks e links de saída (inclusive links dentro das propriedades/frontmatter)
- Embeds: `![[imagem.png]]` renderiza; `![[Nota]]` faz transclusão (1 nível)
- Callouts do Obsidian (`> [!tip] Título`, com os apelidos `faq`, `tldr`, `error`…)
- Propriedades (frontmatter YAML) em tabela; `%%comentários%%` escondidos no modo leitura
- Tags (`#tag` e `tags:` do frontmatter), aba de tags, clique filtra
- Busca no vault inteiro, com filtros `tag:x` e `path:pasta`
- Troca rápida de nota com busca fuzzy (Ctrl+O / Ctrl+P), e cria nota se não existir
- Nota nova na pasta configurada no Obsidian (`newFileFolderPath`), exclusão pra `.trash/`
- Gravação atômica (arquivo temporário + rename) só no Ctrl+S; pergunta antes de perder alterações
- Detecta mudança no disco (Obsidian aberto junto, `git pull`) e recarrega ou avisa conflito
- Histórico voltar/avançar

## Atalhos

| Atalho | Ação |
|---|---|
| Ctrl+O / Ctrl+P | Abrir nota (fuzzy) |
| Ctrl+N | Nova nota |
| Ctrl+S | Salvar |
| Ctrl+E | Alternar ler/editar |
| Ctrl+Shift+F | Buscar no vault |
| Alt+← / Alt+→ | Voltar / avançar |
| F5 | Reler o vault |

## Arquitetura

```
core/   rustsidian-core — lógica pura, sem UI (vault, parser, índices, conversão de Markdown)
app/    rustsidian      — interface egui/eframe (backend glow/OpenGL)
```

- `core/src/parse.rs`: frontmatter, wikilinks, embeds, tags; ignora blocos e código inline.
- `core/src/vault.rs`: carrega a pasta, resolve links como o Obsidian (mesma pasta primeiro,
  depois caminho mais curto), backlinks, tags, busca, salvar/criar/lixeira.
- `core/src/markdown.rs`: traduz a sintaxe do Obsidian para CommonMark com destinos
  `rs-note:`, `rs-missing:` e `rs-tag:`, que a UI intercepta via *link hooks* do egui_commonmark.
- `app/src/app.rs`: a UI. Cliques viram `Action`s aplicadas no fim do frame.

Como o core não conhece a UI, uma interface em Tauri (ou TUI) pode ser escrita em cima
dele sem reescrever a lógica.

## Roadmap

1. ~~MVP: árvore, editor, preview, busca rápida~~
2. ~~Wikilinks, backlinks, busca no vault, tags, frontmatter~~
3. Plugins que o vault usa: git (commit/push via `git2`), boards do Kanban, ícones de pasta
4. Grafo de links, renomear nota atualizando os links (`alwaysUpdateLinks`), abas
5. Live Preview (Markdown formatado enquanto digita): a parte mais difícil no egui

## Testes

```sh
cargo test        # testes do core (parser e vault com pasta temporária)
cargo clippy --all-targets
```
