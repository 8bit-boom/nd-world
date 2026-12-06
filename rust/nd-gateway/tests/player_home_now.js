const test = require("node:test");
const assert = require("node:assert/strict");
const core = require("../../../static/js/player-home-now.js");

test("player home prioritizes active combat and unread handouts", () => {
  const actions = core.nextActions(
    { id: 10, name: "Mara" },
    {
      combat: { turn: "me" },
      handouts_new: 2,
      next_session: { title: "Gate Night", starts_at: "2026-12-10T19:00:00Z" },
      schedule_href: "/schedule?w=neon"
    }
  );
  assert.deepEqual(actions.map((action) => action.label), [
    "⚔ Your turn",
    "📬 2 new handouts",
    "📅 Gate Night"
  ]);
  assert.equal(actions[0].href, "/characters/10#hub-sheet");
  assert.equal(actions[1].href, "/characters/10#hub-handouts");
  assert.equal(actions[0].urgent, true);
});

test("player home surfaces schedule polls when no session is confirmed", () => {
  const actions = core.nextActions(
    { id: 11, name: "Ivo" },
    { polls_waiting: 1, schedule_href: "/schedule?w=neon" }
  );
  assert.deepEqual(actions, [{
    href: "/schedule?w=neon",
    label: "📅 1 poll waiting",
    urgent: true
  }]);
});
