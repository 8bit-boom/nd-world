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
