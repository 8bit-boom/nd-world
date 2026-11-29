# Private player/player and player/GM interactions

The Rust-only gateway implements the fixed `whisper`, `trade`, and `secret_roll`
kinds. It intentionally has no scripting or plugin mechanism.

## Privacy and authorization

- Every world and group is checked against the signed-in user's membership.
- A player can own or interact only with its own characters unless the GM
  explicitly acts for that world.
- P2P text, trade bodies and secret dice answers are private responses and use
  `Cache-Control: private, no-store`.
- The audit table contains actor, target, kind, action, status and timestamps
  only. It never stores P2P text, trade details or secret dice results.
- GM/owner/assistant audit and queue access does not grant reads of arbitrary
  P2P bodies outside queue/audience membership.

## State and replay

All creation mutations require a safe operation ID (`A-Z`, `a-z`, `0-9`, `-`,
`_`, `.`; maximum 96 characters). Reusing an operation ID for a different kind,
payload or participant returns `409`.

Mutations require `revision` and use optimistic concurrency. A stale revision
returns `409` with the current revision. Replaying the same operation ID and
payload returns the original success status and `replayed: true`.

## Kinds

- `whisper`: private text for a recipient or the GM queue.
- `trade`: an equipment swap between two characters of one party, proposed by
  one player and accepted atomically. Offered items leave the sender's own
  equipment and requested items leave the recipient's; the shared party stash
  is never touched (use the stash's own claim/give for that). Amounts are
  checked when proposing and again when accepting, and the proposer must still
  own the offering character. No partial transfer is committed.
- A non-participant asking for an interaction gets the same 404 as for an id
  that does not exist.
- `secret_roll`: existing dice notation grammar, private breakdown/total and no
  public `dice_rolls` row or public dice SSE signal.

## Routes

The canonical routes are:

- `GET/POST /api/direct-interactions`
- `POST /api/direct-interactions/{whisper|trade|secret-roll}`
- `GET /api/direct-interactions/{id}`
- `POST /api/direct-interactions/{id}/{read|ack|respond|cancel|accept|decline}`
- `GET/POST /api/direct-interactions/presence`
- `GET /api/direct-interactions/gm/queue`
- `POST /api/direct-interactions/gm/queue/{id}/{claim|release|resolve}`
- `GET /api/direct-interactions/audit`

The `/api/interactions` forms are compatibility aliases. Unknown kinds and
arbitrary plugin/scripting action names are rejected.

The MCP server exposes fixed tools for the same operations, including
`send_direct_whisper`, `send_direct_trade`, `send_secret_roll`,
`list_direct_interactions`, `respond_direct_interaction`,
`accept_direct_trade`, the GM queue tools and `get_direct_audit`.

## From the map

The live map (`/maps/schematic/{slug}/view`, also inside the editor's Play mode) and the GM map editor have a
**💬 Private** button. It opens this page in a drawer beside the map (`/direct-interactions?embed=1`, loaded on first
open, Esc closes), so whispers, trades, secret rolls, presence and the GM queue work without leaving the map.
The shared TV screen never shows it. Script: `static/js/map-private-panel.js`.
