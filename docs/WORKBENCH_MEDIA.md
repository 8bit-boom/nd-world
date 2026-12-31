# Workbench: reading entity media

The Workbench searches an entity's text. Since this feature it can also search what the entity's pictures show and what its recordings say.

## What is read

For each entity (GM view, nothing filtered):

| Medium | Where it comes from | How it is read |
|---|---|---|
| Portrait | `entities.image_url` | a vision description |
| Kept picture | the Media tab (`media_images_json`) | a vision description |
| In the text / In a note | `![..](/uploads/..)` and `<img src>` in the body and notes | a vision description |
| Audio | `audio_clips` attached to the entity | its stored transcript, else speech-to-text (`stt.rs`: same chunking, 25 MiB request limit and Opus/MP3 re-encode as session recordings) |
| Video | `video_clips` attached to the entity | its stored transcript, else a description of its poster picture, else only its name |

Only files of this app (`/uploads/...`) are read. A web address, a picture pasted into the text (`data:`), a missing file, a picture over 40 MiB (the model gets a smaller copy made in memory; the file is never changed), a non-picture file, a recording over 200 MiB or over 60 minutes is counted as unreadable, with the reason, and never sent anywhere.

## Cache

`ai_media_reads(world_id, url, kind, size, mtime, text, model, created_at)`, one row per file and kind (`image` / `audio`; a video poster is an `image`). A row is used only while the file's size and modification time still match (for stored picture descriptions too), so an edited file is read again and an unchanged one never is. The entity's own rows (transcripts, captions, pictures) are never changed.

## Routes (GM only, per project)

- `POST /api/ai/projects/{id}/media/read` `{entity_ids?: [..], max_items?: 1..100 (default 25)}` starts a background job (`playbook = media_read` in `ai_project_jobs`; progress `done`/`total`, cancel with the usual job route; a server restart marks it `error`). It answers 409 when the project's source policy leaves entities out or a read is already running, and `job_id: null` when nothing is waiting. Each run is capped, so run it again for the rest.
- `GET /api/ai/projects/{id}/media/coverage` counts media (total / read / waiting / unreadable / video with only a name), the reasons, examples, per kind, and the last run's notes. It reads no file contents and calls no model.

## Where the text goes

- The `entities` group of the ranked corpus appends a `Media` section to each entity (`[Portrait] ...`, `[In the text] ...`, `[Audio: name] ...`), so it is chunked and ranked like normal text. Building the corpus uses the cache and stored transcripts only and never calls a model.
- The `get_entity` read tool (and so the agent) returns a `media` list with each item's status and text.
- Players: the player evidence preview is built from what a player may see (visible entities, with hidden blocks stripped) and never reads the cache, so a hidden picture's description cannot reach it. Test: `a_players_view_never_carries_what_was_read_from_a_hidden_picture`.

## Vision

A picture is sent as one chat call with an `image_url` part (base64 data URL). Before the first picture, Studio's `/api/inference/status` is asked; when it reports `is_vision: false` pictures are skipped with a note (audio still runs). If Studio does not say, the call is tried.

## Limits

- Not verified against a real vision model; the tests use a mock Studio.
- `/static/...` pictures and web addresses are not read.
- A description is at most 4,000 characters; the corpus carries 1,500 per medium.
- Descriptions can be wrong: they are search aids, not canon.

## Made files are not entity media

Files the Workbench makes (`WORKBENCH_TOOLS.md`) can be added to a project's sources; they are read as text with `read_file`'s extraction, never by the picture or audio reader, and `ai_media_reads` does not hold them. The `world_only` source policy that stops media reading also stops a made file from being added.
