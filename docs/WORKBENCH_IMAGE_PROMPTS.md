# Image prompts in the Workbench

The Workbench chat can write a prompt for an image model from the world's material, the way that model wants to be prompted.

## Using it
- Ask for it: "give me a Krea 2 prompt of Karlund", "промпт для картинки таверны, хрома". Or turn on **🖼 Image prompt** and just describe the picture.
- **Image model**: *Automatic* takes the model named in the message (spellings like `flux2`, `z-image`, `крея 2` are understood), else the one you last picked
  in the list, else the neutral natural-language guide. A model picked in the list wins over the message; the answer then mentions both.
- The line under the answer names the guide and why it was chosen. The prompt is in a code block with Copy; a second block holds the negative prompt, only for
  models that use one.
- **With other switches:** 🖼 Image prompt works together with ✨ Create, ✍ Write as entity text and ❓ Ask me first: the questions come first, then the entry, then
  the picture prompt. An entry reads GM-only text, so check the prompt. Without the switch, a message that only asks for a prompt gives only a prompt.
- Ordinary words are not model names by themselves ("a pony", "chroma key", "moss-covered").

## Guides
Built-in guides live in `assets/image_prompts/guides.json` (compiled into the gateway): short and full rules, an output template, whether there is a negative
prompt, and the sources with the date they were read, plus what could not be checked. Under **Image prompt guides** the GM can read them, change them, add
their own and reset. Changes are kept in the instance's database (`ai_image_guides`), for all its worlds; an update never overwrites them, and the editor says
when the built-in text has changed since.

Small and Compact language models, Inkling 2 Mini, 3-bit and smaller files of models up to 30B, Gemma E2B/E4B and models of unknown size get the short rules.
There is no Gemma 4 model profile: Gemma is judged by the size and quant in its name. The "Small model" setting overrides this (Off = full rules).

## The world's look
With an enabled [world style guide](WORKBENCH_STYLE.md), an image turn also gets the world's picture guidelines. The model guide's format and length win.

## Hidden text
The picture may be shown to players, so `[gmonly]`, `[for=]` and `[reveal=]` blocks are left out of the material read for an image prompt, unless the message
asks for them ("include the secrets", "для мастера"). This covers the source material only: what was said earlier in the chat and the project's page notes are
not filtered (the model is told to leave secrets out), and entries hidden from players as a whole are still read. Check the prompt before you use it.

Image prompts are made in the Chat tab; the Entities tab, the agent and jobs do not use the guides.
