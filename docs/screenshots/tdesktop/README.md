# Telegram Desktop 7.3.2 — capturas de referência (issue #2, tarefa 7)

Capturadas no Wayland nativo (tema escuro padrão `night.tdesktop-theme`), monitor 1.6×, janela 1176×704 pt (= 1882×1127 px físicos; pt = px / 1.6).

## Arquivos

| Arquivo | Estado |
|---|---|
| `main-window-stickers-open.png` | janela principal 2 colunas + painel Emoji/Stickers/GIFs aberto na aba Stickers (overlay ~246 pt do header ao composer), chat com bolha enviada selecionada, sticker grande e sticker único do composer |

## Âncoras de cor confirmadas nesta captura (amostra direta)

| Token | Hex | Estado |
|---|---|---|
| `windowBg` (lista) | `#17212B` | ✅ confere com `theme.rs` |
| `msgOutBg` / `dialogsBgActive` (bolha enviada e linha ativa) | `#2B5278` | ✅ |
| `historyBg` (canvas) | `#0E1621` | ✅ (amostras fora de bolha) |

## Estados ainda a capturar (requerem interação na janela do usuário)

Info (3ª coluna), drawer, busca global, busca no chat, menu de contexto de mensagem (in/out/foto), menu de conversa, menu do header, comandos de bot, Settings (todas as páginas), lightbox, player de voz, seleção de mensagens, "Conectando…".

Referência canônica dos valores: `experimental/egui-chat/TELEGRAM_STYLE_METRICS.md` (extraído dos `.style` do tdesktop 7.3.2).
