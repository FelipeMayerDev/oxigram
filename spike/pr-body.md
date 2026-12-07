Closes the evidence leg of #7's media work — the webm/VP9 decode follow-up declared by PR #143. **Spike only: no app code touched, no app dependencies changed.** `spike/webm-decode` is its own throwaway workspace (per-backend cargo features), `docs/webm-decode-spike.md` holds the full report. The user decides from the report; nothing here is wired in.

**Measured on Arch, quiet machine, 3 passes × 180 frames after warmup** (full tables in the report):

| Option | New crates | 240p VP9 ms/frame | 720p VP9 ms/frame | Peak RSS | Alpha (Telegram stickers) | Verdict |
|---|---|---|---|---|---|---|
| Hand-rolled ffmpeg pipe (std only) | 0 | 0.11–0.13 (app-side; child decodes) | 1.28 | app 3–6 MB + **child 76–191 MB** | yes | viable stopgap |
| `ffmpeg-sidecar` 2.7.1 (defaults off) | 2 | 0.13–0.14 | 1.74–1.89 | app 4–17 MB + child | yes | adds nothing over pipe on Arch; defaults = 49 crates incl. rustls/aws-lc |
| Pure Rust: `rusty_vp9` + `symphonia-format-mkv` | 13 | 0.71–0.73 | 5.08–5.30 | **6–27 MB** | **no — blocker** | not shippable for stickers yet |
| libav: `ffmpeg-sys-next` 9.1 | 2 (+bindgen) | **0.21** | **1.38–1.42** | 38–48 MB | yes (`yuva420p`→RGBA) | fastest in-process, byte-exact vs ffmpeg CLI |
| GStreamer 0.25 crates (already in tree) | 0 on Linux | 0.37–0.39 (VA-API hw) | 2.86–2.90 (hw, flat) | 35–65 MB | yes via `vp9alphadecodebin` | the zero-new-deps path |

Key findings:
- **`decodebin` autoplugs VA-API hardware VP9 decode** on this machine — gst's CPU stays flat with resolution; output is hw-rounding (≈27 dB vs libvpx), pin `vp9dec` for software parity.
- **`rusty_vp9` 0.3.0 diverges from libvpx** on real libvpx-encoded clips (loop-filter edge artifacts; frame-0 PSNR 12 dB → 54 dB at frame 100, chroma exact, solid-color clips bit-exact) and has **no alpha path**; `symphonia-format-mkv` parses `BlockAdditional` but never exposes it. Telegram webm stickers are VP9+alpha → the pure stack can't ship stickers today.
- **libav output is byte-identical to the ffmpeg CLI** across all 540 frames of every clip; clean build 7.5 s incl. bindgen (libclang present on Arch, headers ship with `ffmpeg` 9.1, matching `ffmpeg-sys-next` 9.1).
- Clean compile costs: baseline 0.3 s · sidecar 1.2 s · pure 5.6 s · libav 7.5 s · gst 16.8 s.
- App `cargo check` (root workspace + egui-chat) stays green; the spike is a separate workspace, app Cargo.tomls untouched.

Recommendation (full argument in the report): **libav (`ffmpeg-sys-next`) for stickers behind a safe wrapper** — new dependency, needs sign-off, evidence above; **strict no-new-deps fallback: GStreamer appsink + `vp9alphadecodebin`** (zero new crates on Linux); playback stays on the existing gst `playbin` backend; avoid pure-Rust decode for stickers today.

Reproduce: `spike/media/gen.sh`, then `spike/measure.sh` (decode matrix) and `spike/measure_builds.sh` (clean compile times).
