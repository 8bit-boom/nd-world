# Workbench output language

What the AI writes (answers, questions, entries, jobs) is in one language per request. `world_workbench/language.rs` decides; the page only picks a value.

## Which language wins

1. A request named in the message itself ("answer in English", «отвечай по-русски»).
2. A one-message choice (**This message only**, `output_language` in the request).
3. The project's saved choice (**Answer in**, `output_language` in `wb-settings`): `auto`, a code, or `other:<name>`.
4. Automatic: the page's language when it is not English, else the language the message is clearly written in.

The Entities tab shares the setting. On an English page its Automatic stays English unless the idea is clearly in another script.
Continuing an answer keeps the language of the answer continued. Improve, Shorter, Longer and Fix keep the entry's own language unless the request
names another; the tab then offers one click to write it the other way.

## What the model is told

The server writes the instruction and puts it last. The browser adds no line of its own (a line from an old client is removed).
English and Russian get one short rule about names; other languages also get the longer block (translate headings, keep `Summary:`, `Tags:`,
`Secrets:` and JSON keys in English, `kind` stays a keyword). Existing names are never translated. Picture prompts stay English unless the image
guide says otherwise.

## When the model slips

- A chat answer that starts in the wrong script is stopped and asked once more; if it is wrong again it is kept and the page offers **Rewrite**.
- A wrong `summary`, `body` or `secrets` of a made entry, or a wrong long-text section, gets one repair request that must keep the known names.
- Questions that all come back in the wrong script are asked once more (Ask me first and the Entities tab); else the built-in ones are used
  (translated for German, Spanish, French, Japanese, Chinese and Russian).
- Languages that share a script are only told apart in long texts. A language typed under **Other** is not checked.

## Not done

- Aliases in another alphabet are not suggested.
- Questions written by the chat model itself in an `nd-ask` block are not re-asked.
