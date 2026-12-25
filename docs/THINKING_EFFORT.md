# Thinking effort

Thinking models can reason at different levels (for example a Qwen3.x model in Unsloth, or gpt-oss: low / medium / high). nd-world sends the level
whenever Thinking is on:

* the OpenAI-style top-level `reasoning_effort: "<level>"`, and
* the chat template's own kwarg `chat_template_kwargs.reasoning_effort` (next to `enable_thinking: true`).

A model whose template does not read them ignores them. With Thinking off nothing about effort is sent. The level is free text so it can be whatever the
model's template knows (`minimal`, `low`, `medium`, `high`, `max` …). The special level **`off`** means thinking off.

**Which levels a model has** (the Workbench's Think menu): its own list in Settings, else what Studio reports, else its profile's (Qwen4: low, high, xhigh),
else low / medium / high. A model whose thinking is only on or off (Qwen3.5, 3.6) shows **Off** and **On · Low / Medium / High**: the level then chooses how much of
the world is read, not how hard the model thinks. In the Workbench, a saved level the model lacks runs as the nearest one (the higher on a tie), so `medium` on
Qwen4 is `high`. Outside the Workbench, a level a profile's template would reject is simply not sent. A model that thinks by itself (every profile today) gets no
written-notes passes unless "Extra thinking passes" is ticked: chat turns, the agent, the deep audit and chat jobs alike. A model that cannot think by
itself keeps the passes; a small one gets a single notes pass, with thinking off.

**Which level is used (first that is set):**
1. the request's own choice (the chat's **Effort** menu next to 🧠 Thinking; `effort` in the body of `/api/ai/stream` and `/api/ai/assist`; `default` = fall through);
2. the model's override: Settings → System → Per-model overrides → *Thinking effort for this model*;
3. the instance default: Settings → System → *🧠 Thinking effort* (stored in the `nd_prefs` table, key `thinking_effort`);
4. nothing: the model's own default.

**Effort by task.** Only while nothing above 4 is set: titles, tags, summaries, extraction and repair steps do not think; batch items and long-text sections
use Low (if the model has it); looking for lore conflicts uses High (only for a model known to think); chat and the agent keep the model's default. One
conversation or agent run never changes its level.

## Room for the thought

`max_tokens` covers the thought and the answer together. When a length was asked for and the model will think (or cannot stop), this much is added on top,
never past what the window has left and never more than 40 % of it. Small model: 4,096. Compact: 8,192. Large: 8,192 (low), 16,384 (medium), 24,576 (high).
`THINKING_HEADROOM_TOKENS`, when set, replaces the table. When no length was asked for, `max_tokens` is left out so Studio keeps room for the answer itself. A
length you set yourself (sampling `num_predict`) is sent as it is. The load presets also offer Studio's own thinking cap (4,096 for a small model, else 16,384)
with "Time is up. Answer now."; it applies to every program using the loaded model.

**Which model thinks how** (advice, not measured; see [Which model for what](MODEL_PROFILES.md#which-model-for-what)): Inkling 2 Mini cannot stop thinking, so give it the agent
rather than many short structured jobs; `nd-gateway --benchmark` shows the characters each case spent thinking.

## A thought with no answer

* If only reasoning comes back, the request is made once more with thinking off (the lowest level for a model that cannot stop) and "Answer now.". The message's
  details line says "The model only thought; asking again without thinking". A Large model whose thought was cut by the length limit first gets the same
  request with twice the limit, within what the window has left (not when the limit is your own `num_predict` of a Workbench project, and not when the
  thought was going round in circles).
* A thought that goes round in circles is stopped and takes the same path (streamed requests). A Small model's thought is also stopped past a character cap:
  Low 6,000, Medium 16,000, High 40,000 (`AI_THINK_CAP_LOW`, `_MEDIUM`, `_HIGH`).

Every AI feature that thinks (chat, recap, assist, importers, the media renamer, NPC talk …) uses 2 and 3 automatically; 1 is available on the chat and the
assist API. The Thinking checkbox still decides whether the model thinks at all.
