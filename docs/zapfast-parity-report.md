# ZapFast → rustgram: o que copiar para acelerar o chat

Fonte: leitura completa do AGENTS.md + `src/backend/worker/prefetch.rs`, `src/image_cache.rs`, `src/archive.rs`, `src/backend/worker.rs` (clone em /tmp/zapfast-src).

## TL;DR

O zapfast é "rápido pra pegar mensagens" por **uma razão principal** que a gente não tem: **prefetch de histórico em background** (serial, throttled, com fila por chat). O resto são micro-ganhos.

## 1. Background history prefetch — **O gap real** (impacto alto)

`src/backend/worker/prefetch.rs` (980 linhas): fila serial de chats pedindo páginas antigas ao telefone **sem o usuário abrir nada**.

- `HISTORY_GAP = 300s` entre requests de background (cada request acorda o telefone; iPhone mostra "Syncing with WhatsApp" — por isso tão espaçado)
- `HISTORY_MAX_PAGES = 5` por chat por sessão (não drena o histórico todo de uma vez)
- Backoff por chat em timeout: `30s × 2^n`, cap 900s, máx. 3 sem resposta antes de pausar o chat até reconectar
- **Focus promotion**: o chat aberto salta pra frente da fila
- `promote()`: quando o leitor pede a página que um request de background já está buscando, o request é "promovido" — não gasta o orçamento de background nem rotaciona a fila
- Set de "exhausted" (telefone disse que não tem mais) até reconectar
- Fila só é reconstruída quando a lista de chats muda

**No rustgram hoje**: páginas carregam só no open (SQLite sync → rede via PageQueue). Primeira visita a um chat antigo = espera a rede.

**Porte pra cá**: pump no `online_worker` + Request novo `BackgroundPage` (nos dois dispatch sites), estado de fila ~150 linhas no app. **Manter o throttle de 300s** ou repetimos a saga do FLOOD_WAIT.

## 2. LRU de texturas por BYTES, não por contagem (impacto médio)

`image_cache.rs` (372 linhas): egui só expulsa texturas de SVG; zapfast rastreia último frame desenhado por URI e faz `sweep()` até caber em **48 MiB de pixels decodificados** (imagens em decodificação contam como BUDGET/96 até o decoder reportar o tamanho real).

No rustgram o `Pictures` é LRU por **contagem** (512 entradas) — 100 thumbnails pequenos custam igual a 100 fotos grandes. Migrar pra byte-budget: `entries` já guarda o `TextureHandle`; custo = `w×h×4` (tamanho conhecido pós-decode, chegando pelo `Update::Image`). ~60 linhas.

## 3. O que o zapfast tem e a gente JÁ tem (nada a fazer)

- **Batch de escritas SQLite**: `save_messages` já transaciona por chamada (o zapfast criou `begin_batch` porque commitava linha a linha na 1ª sincronização — 15× o tamanho do arquivo)
- **Colapso de requests duplicados**: nosso `PageQueue` colapsa por revision; o `pending_older` deles faz o mesmo por chat
- **Query de página**: eles precisam de tie-break `history_order` porque o WhatsApp tem timestamps empatados; nosso `ORDER BY id DESC` na PK `(peer_id,id) WITHOUT ROWID` é suficiente (ids do Telegram são monotônicos por chat)
- **Retry de mídia com estado inline** ("click to retry" na bolha, nunca toast): nosso `failed_until` no Pictures é equivalente
- **Reupload de mídia expirada**: WhatsApp-only (mídia do Telegram não expira)

## 4. Micro-ganhos opcionais

- **Busca sem acentos**: eles fazem fold de acentos no LIKE (`search_ignores_accents_and_case`). O nosso busca no texto `enc()` sem fold. Barato se quiser.
- **Wheel step por OS** (120pt no Linux) e glide de touchpad: território de fork do egui — skip.

## 5. Pitfalls do egui que eles documentaram (conferência com o nosso código)

- `consume_key` casa com Shift segurado (inspecionar eventos p/ Enter vs Shift+Enter) ✓ já fazemos
- `ui.horizontal` dentro de bolha alinhada à direita inverte (usar `Layout::left_to_right` explícito) ✓ já fazemos
- Click target da bolha registrado **antes** do conteúdo pra links internos ganharem ✓ já fazemos
- `context_menu` no response é roubado por widgets internos → ler right-click do input na row e abrir `Popup::menu` manualmente ✓ já fazemos (paridade skill)

## Plano sugerido (próxima rodada)

1. **BackgroundPage pump** com o modelo do prefetch.rs (fila serial, 300s gap, 5 páginas/chat, backoff exponencial por chat, focus promotion) — mata o "primeira visita lenta" em chats antigos
2. **Byte-budget no Pictures** — mata qualquer crescimento de RAM em scroll longo de fotos
3. Busca sem acentos — se quiser polir
