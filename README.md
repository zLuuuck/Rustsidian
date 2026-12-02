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

Mesma máquina, mesmo vault, Obsidian 1.15 (Flatpak, com os plugins do vault).
Memória somada em todos os processos de cada app depois que estabiliza:

| | Obsidian 1.15 | Rustsidian | Ganho |
|---|---|---|---|
| Processos | 7 (Electron: main, renderer, GPU, rede, zygotes…) | 1 | |
| Memória **PSS** (divide libs compartilhadas de forma justa) | 718 MB | 99 MB | **7,3×** |
| Memória própria (RssAnon) | 504 MB | 48 MB | **10,5×** |
| Até a memória estabilizar (≈ pronto) | ~8,5 s | ~1,7 s | **5×** |
| CPU parado por 10 s | 13 ticks | 2 ticks | ~6× |

"Pronto" é aproximado: o momento em que a memória para de crescer. CPU em ticks de
1/100 s. O script de medição soma `Pss` de `/proc/<pid>/smaps_rollup` de cada processo.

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

- **Editor com destaque de Markdown**: títulos grandes, negrito de verdade (fonte variável
  Noto Sans, eixo `wght`), itálico, código, links, tags, `==destaque==`, tarefas riscadas;
  os marcadores (`#`, `**`, `[[`) ficam apagados mas editáveis
- **Abas**: Ctrl+clique / botão do meio abre em aba nova; abas restauradas ao reabrir
- **Renomear / mover nota** (F2 ou duplo clique no título) atualizando os `[[links]]` no vault
  inteiro, preservando `#seção`, `|alias` e embeds
- Árvore de pastas com contagem de notas (o plugin *file-explorer-note-count*), que se abre
  sozinha até a nota atual
- Modo leitura e modo dividido (editor + preview ao vivo), com título da nota no topo
- Propriedades com `[[links]]` clicáveis
- Troca rápida sem texto mostra as notas editadas recentemente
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
| Ctrl+O / Ctrl+P | Abrir nota (fuzzy); Ctrl+Enter abre em aba nova |
| Ctrl+N | Nova nota |
| Ctrl+S | Salvar |
| Ctrl+T / Ctrl+W | Nova aba / fechar aba |
| Ctrl+Tab / Ctrl+Shift+Tab | Próxima / aba anterior |
| Ctrl+clique, botão do meio | Abrir link/nota em aba nova |
| F2 | Renomear / mover a nota |
| Ctrl+E | Alternar ler/editar |
| Ctrl+Shift+F | Buscar no vault |
| Ctrl+\ | Mostrar/esconder a barra lateral |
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
- `app/src/app.rs`: a UI. Cliques viram `Action`s aplicadas no fim do frame. Abas guardam
  o caminho da nota (não o índice, que muda quando o vault é relido).
- `app/src/highlight.rs`: destaque do editor (gera um `LayoutJob`; o texto do job é
  idêntico ao buffer, garantido por teste, senão o cursor se perde).
- `app/src/fonts.rs`: carrega a Noto Sans variável do sistema, com fallback pras embutidas.

Como o core não conhece a UI, uma interface em Tauri (ou TUI) pode ser escrita em cima
dele sem reescrever a lógica.

## Roadmap

1. ~~MVP: árvore, editor, preview, busca rápida~~
2. ~~Wikilinks, backlinks, busca no vault, tags, frontmatter~~
3. ~~Abas, renomear/mover atualizando links, editor com destaque, tema~~
4. Grafo de links, Kanban (boards `kanban-plugin`), git (commit/push), ícones de pasta,
   arrastar e soltar na árvore, autosave opcional
5. Live Preview completo (esconder os marcadores fora da linha do cursor)

## Testes

```sh
cargo test        # testes do core (parser e vault com pasta temporária)
cargo clippy --all-targets
```
