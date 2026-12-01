# Thinking effort

Thinking models can reason at different levels (for example a Qwen3.x model in Unsloth, or gpt-oss: low / medium / high). nd-world sends the level
whenever Thinking is on:

* the OpenAI-style top-level `reasoning_effort: "<level>"`, and
* the chat template's own kwarg `chat_template_kwargs.reasoning_effort` (next to `enable_thinking: true`).

A model whose template does not read them ignores them. With Thinking off nothing about effort is sent. The level is free text so it can be whatever the
model's template knows (`minimal`, `low`, `medium`, `high`, `max` …). The special level **`off`** means thinking off.

**Which level is used (first that is set):**
1. the request's own choice (the chat's **Effort** menu next to 🧠 Thinking; `effort` in the body of `/api/ai/stream` and `/api/ai/assist`; `default` = fall through);
2. the model's override: Settings → System → Per-model overrides → *Thinking effort for this model*;
3. the instance default: Settings → System → *🧠 Thinking effort* (stored in the `nd_prefs` table, key `thinking_effort`);
4. nothing: the model's own default.

Every AI feature that thinks (chat, recap, assist, importers, the media renamer, NPC talk …) uses 2 and 3 automatically; 1 is available on the chat and the
assist API. The Thinking checkbox still decides whether the model thinks at all.
