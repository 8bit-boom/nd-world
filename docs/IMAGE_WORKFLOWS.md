# Image workflows (Unsloth Studio)

The Image Gen tab has a bar of Studio's Images workflows above the prompt. All of them run as ordinary image jobs (`POST /api/ai/imagegen/jobs`, also "Generate in Background")
and reach Studio's `/api/inference/images/generate` as its own fields. The loaded model decides which ones work; the bar dims a workflow the model does not list
(Studio's status `workflows`) but never blocks it, and Studio's refusal is shown as the job's error.

| Mode | What it needs | Sent to Studio |
|---|---|---|
| **Create** | the prompt | text-to-image. With *Highres fix* on: Studio's own `hires` (scale from the target size, denoise, steps) when the model has the control; else a second img2img pass here; else (a family without img2img, e.g. krea-2) the picture is enlarged and sharpened here |
| **Edit** | source picture, instruction prompt, optional reference pictures | `workflow: "edit"`, `init_image`, `reference_images`; no size (Studio keeps Image 1's) |
| **Transform** | source picture, denoising strength | `init_image` + `strength` |
| **Inpaint** | source picture, a painted mask, strength, edge blur, "only the painted area" + padding | `init_image`, `mask_image` (white = redraw, resized to the source), `strength`, `mask_blur`, `inpaint_only_masked`, `inpaint_padding` |
| **Extend** | source picture, pixels to add on each side, strength | the canvas is grown here (margins filled with a blurred stretch of the picture, sizes rounded up to 16) with a mask over the new area: `workflow: "outpaint"`, `init_image`, `mask_image` |
| **Upscale** | source picture, factor (up to 4), optional model upscaler (from Studio's `upscale_models`), detail added | `init_image`, `upscale`, `upscale_model`, `strength` |
| **Reference** | source picture + at least one reference picture | `workflow: "reference"`, `init_image`, `reference_images` |

A result card's **→ Use as source…** sends a picture to any of them. The pictures travel as data URLs (or `/uploads/…` paths); the server turns them into PNG.
Job parameters added: `mode`, `mask_image`, `reference_images` (one per line), `mask_blur`, `inpaint_only_masked`, `inpaint_padding`, `extend_top/right/bottom/left`.
Code: `imagegen_studio` in `rust/nd-gateway/src/ai.rs`, the page side in `static/js/ai-chat-image-modes.js`, tests `tests/imagegen_modes.rs` and `tests/imagegen_hires.rs`.

## Other Studio features on the tab
* **Sampler, noise schedule, CLIP skip, CFG rescale, variation seed:** sent only where the loaded model has the control (Studio's status `samplers` / `sd_controls`); the sampler and schedule lists on the page come from Studio (`GET /api/ai/imagegen/samplers-schedulers`, first entry "default" = the model's shipped scheduler) and the controls the model lacks are hidden.
* **Live progress:** `GET /api/ai/imagegen/progress` is Studio's generate-progress: percent, step, time left, phase and the live latent preview.
* **Cancel:** cancelling a job also tells Studio to stop rendering (`POST /api/inference/images/generate/cancel`), so the GPU is freed.
* **Per-picture details:** each job keeps, per picture, the seed Studio really used, the render time and the size (`meta` on the job); a result card shows them and **♻ Reuse seed** puts the seed back in the Seed box.
* **Detailer (fix faces / hands) and the prompt upsampler (FLUX.3):** `detailer_targets` (+ `detailer_denoise`) and `enhance_prompt` (`on` / `off`) in any mode; the detailer needs a model with inpaint and Studio's SAM 3 download.
* **LoRAs:** the picker lists what Studio's own Images screen lists: `GET /api/models/diffusion-loras?family=<loaded family>` (the curated catalog plus the files in Studio's `loras/diffusion` folder), shown by display name, with the adapter's default strength filled in when picked. `GET /api/ai/imagegen/loras` returns `loras` (the exact ids), `items`, `supports_lora` and the reason when the loaded model takes none. The chosen ones go to Studio as `loras: [{id, weight}]` (weights 0 to 2); a model without adapter support says why instead of ignoring them. A build that bakes adapters in at load time refuses a different list: the job error then points you at Studio's Images tab to load it with the adapter.

## Adding LoRAs
Studio has no upload route for diffusion LoRAs: it reads them from its `loras/diffusion` folder (`/opt/unsloth-studio/loras/diffusion` in the official Docker image, `~/.unsloth/studio/loras/diffusion` on a desktop install) and lists them by the file name without its extension. Two ways in, both under the LoRA list on the Image Gen tab:
* **⬆ Upload LoRA file…** (`.safetensors` or `.gguf`, up to 4 GB; larger files go up in parts): the gateway writes the file into Studio's folder, so that folder has to be shared with the nd-world container. Mount it and set `UNSLOTH_LORA_DIR` to where it appears in nd-world (for example `UNSLOTH_LORA_DIR=/studio-loras`; `MAX_LORA_UPLOAD_BYTES` changes the cap). The file name is cleaned (letters, digits, `. _ -`), an existing LoRA is never overwritten, and a small `<name>.json` is written next to it with the family and the default strength you give, so Studio lists it only for matching models and presets its weight. Without the variable the button explains this.
* **＋ Hugging Face id…**: type `owner/name` or `owner/name:file.safetensors`; Studio downloads it the first time it is used.
Routes (GM): `POST /api/ai/imagegen/loras/upload/direct|chunk|complete`. Code: `lora_*` in `edits.rs`, test `tests/lora_upload.rs`.

## Loading with settings, Reapply LoRAs, and "What can Studio do?"

- `POST /api/ai/unsloth/image/load` passes Studio's load-time settings on (`model_kind`, `engine`, `memory_mode`, `speed_mode`, `transformer_quant`,
  `attention_backend`, `base_repo`, `vae_file`, `text_encoder_file`, `family_override`, `cpu_offload`, `loras`), each checked first. Studio refuses what the
  loaded engine cannot serve.
- `POST /api/ai/unsloth/image/reapply` reloads the model with a LoRA set only when it differs from the adapters baked into the loaded build (weights alone
  change live). A load is a heavy, shared-GPU action, so it is never started silently by a generate.
- Settings → Studio → "What can Studio do?" (`GET /api/ai/unsloth/capabilities`) runs read-only GETs and reports chat, images, audio, video, fine-tuning
  and export as supported / forbidden / unsupported / unknown / unreachable, plus an API-schema fingerprint that changes when Studio updates.
- Hires/upscale results record what really ran (`executed`: `img2img` or `local-resize`), and the Workbench's Effort levels are the loaded model's own.

## Export to GGUF and advanced training settings

- Settings → Studio → "Export a trained model to GGUF": `POST /api/ai/unsloth/export/start` loads the checkpoint in Studio's export worker, then exports
  (pinned to that checkpoint with `expected_checkpoint`), `GET .../export/op?id=` follows it, `POST .../export/cancel` stops only that export's current
  Studio operation. One export at a time; state is kept in memory (after an nd-world restart it shows "unknown", Studio's `/export/status` still tells).
  Promoting the result is deliberately manual: load the .gguf from Studio's Models tab, test it, then choose it in Settings.
- Export card → "Advanced training settings": epochs, batch size, learning rate, LoRA rank/alpha/dropout, context, accumulation, weight decay, warm-up,
  save/early-stop, seed. Sent as `advanced` (JSON) and checked against Studio's own ranges (`train::apply_advanced`); unknown fields are refused by name.

## Audio and video from the world

- Audio page → "Make audio with Studio from this world": pick a session, NPC, place or faction (`GET /api/ai/unsloth/audio/lookup?q=`); its own summary becomes
  editable starting text (`audio/context`: narration `speak`, a `music_prompt`, a `video_prompt`). Workflows: narrate/speak, a saved voice (clone, reference =
  a voice Studio already holds), music, sound effect. `POST audio/run` checks the body (only those workflows and allowed keys), runs Studio's
  `/api/inference/audio/run` as a background operation (`audio/op?id=`, kept in `studio_ops`), and saves each take as a GM-only clip of the world.
  Models and voices come from Studio's own catalog (`audio/catalog`). Not built: uploading a new reference voice, audio edit / convert / separate.
- Video page: "prompt from the world" fills the existing AI video form from the same context (video jobs themselves were already there).
