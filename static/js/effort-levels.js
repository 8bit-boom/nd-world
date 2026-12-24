// The model's effort levels as the pages show them: Studio-style names, the tier each level does extra work at, and a plain hint per level.
// Pure helpers (no DOM): the Workbench Effort control, the AI Chat Effort list and Node tests share them.
(function (root) {
  const NAMES = { off: "Off", none: "Off", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", xhigh: "XHigh", max: "Max" };
  function label(level) {
    const l = String(level || "").toLowerCase();
    if (NAMES[l]) return NAMES[l];
    return l ? l.charAt(0).toUpperCase() + l.slice(1).replace(/[-_]/g, " ") : "";
  }
  // the list as nd-world shows it: `none` is Off, Off first and once, no duplicates, Studio's order
  function normalize(list) {
    const out = ["off"];
    (list || []).forEach((raw) => {
      const l = String(raw || "").trim().toLowerCase();
      if (l && l !== "none" && l !== "off" && out.indexOf(l) < 0) out.push(l);
    });
    return out;
  }
  // same rule as the server's tier_of: the on-levels are cut into thirds by the middle of each place (six levels: 2 low, 2 medium, 2 high)
  function tierOf(pos, n) {
    if (n <= 1) return "medium";
    const t = Math.floor(((2 * pos + 1) * 3) / (2 * n));
    return t <= 0 ? "low" : t === 1 ? "medium" : "high";
  }
  function tier(level, levels) {
    if (!level || level === "off" || level === "none") return "off";
    const on = normalize(levels).slice(1), i = on.indexOf(level);
    return i < 0 ? "off" : tierOf(i, on.length);
  }
  // the level of `levels` for a saved one the model lacks: the nearest on the scale, the higher one on a tie ("" for a name off the scale). Same rule as the server.
  const SCALE = ["minimal", "low", "medium", "high", "xhigh", "max"];
  function nearest(level, levels) {
    const l = String(level || "").toLowerCase(), on = normalize(levels).slice(1);
    if (l === "off" || l === "none") return "off";
    if (on.indexOf(l) >= 0) return l;
    const want = SCALE.indexOf(l);
    if (want < 0) return "";
    let best = "", dist = Infinity, place = -1;
    on.forEach((x) => {
      const p = SCALE.indexOf(x), d = Math.abs(p - want);
      if (p >= 0 && (d < dist || (d === dist && p > place))) { best = x; dist = d; place = p; }
    });
    return best;
  }
  // ctx: the server's think-levels report ({off_sends, same_strength, switch_only})
  function hint(level, ctx) {
    ctx = ctx || {};
    const l = String(level || "").toLowerCase();
    if (ctx.switch_only && l !== "off" && l !== "none" && l) return "Thinking on. This model's thinking is only on or off: the level chooses how much of your world is read.";
    if (l === "off" || l === "none") {
      return ctx.off_sends && ctx.off_sends !== "none"
        ? "Off means the model's lowest level (" + label(ctx.off_sends) + "): this model has no real off switch, so it still thinks a little."
        : ctx.off_sends === "none" ? "Off sends effort none (the experimental switch for this model is on)." : "Thinking off.";
    }
    const same = (ctx.same_strength || []).indexOf(l) >= 0 && ctx.same_strength.length > 1;
    return same ? label(l) + ": " + ctx.same_strength.map(label).join(" and ") + " are the same strength (0.99) in this model's template." : "";
  }
  // the visible name of a level on a button / option: plain "Off" where Off really is off, "Off (minimal)" where Off sends the model's lowest level
  function levelLabel(level, ctx) {
    const l = String(level || "").toLowerCase();
    const sends = ctx && ctx.off_sends;
    if ((l === "off" || l === "none") && sends && sends !== "none" && sends !== "off") return "Off (" + label(sends).toLowerCase() + ")";
    if (ctx && ctx.switch_only && l && l !== "off" && l !== "none") return "On · " + label(level);
    return label(level);
  }
  const core = { label, levelLabel, normalize, nearest, tierOf, tier, hint };
  if (typeof module !== "undefined" && module.exports) module.exports = core;
  root.NdEffort = core;
})(typeof window !== "undefined" ? window : globalThis);
