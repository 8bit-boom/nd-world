# Primary sources: entries tagged in a Workbench chat

The GM can tag up to eight entries that an answer should be built on.

- Type `@` and a name (or another name, Latin or Cyrillic) in the message box, or press **@** and search. Every entry of the world can be found.
- Tags show as chips above the box, stay with the chat (`ai_project_chats.primary_json`) until removed, and are sent with each message of it.
- Each tagged entry is put first in the source material, whole: names, summary, description, the text read from its pictures and clips, its stat block and its
  direct connections. It is cited like any passage (`[S1]`…), the model is told to base the answer on these and use other passages only for gaps, and it is not
  retrieved a second time. This holds in normal chat, Deep read, Ask me first, entity text, Create and image prompts.
- Room: the tagged entries may take the whole share of the window that passages get (on Small and Compact models, the tier's passage cap); other passages get
  what is left. An entry that does not fit is cut at its end with a mark, or left out, and the answer names it. Nothing is dropped without saying so.
- GM notes on an entry (`entity_notes`) are not read, as the chat does not read them otherwise. Hidden blocks follow the chat's rules: read for the GM, left out
  for an image prompt unless asked for.

Chat tab only: the Entities tab, the agent and jobs do not use the tags.
