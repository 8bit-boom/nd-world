"use strict";
// The Text styles tool (docs/TEXT_STYLES.md): themed presets, Zalgo, letter styles, runes and Ogham, a symbol picker and effect tags,
// applied to the selected text of a field or used on its own (/text-styles). The generators are pure (node tests use them);
// the dialog is below. What the tool writes is ordinary text; effect tags are drawn by css/nd-text.css and only inside nd-world.
(function (root) {
  const T = typeof module !== "undefined" && module.exports ? require("./nd-text.js") : root.ndText;

  // ── random, repeatable: "re-roll" is another seed ─────────────────────────
  function rng(seed) {
    let a = (seed >>> 0) || 1;
    return function () {
      a = (a + 0x6d2b79f5) >>> 0;
      let t = Math.imul(a ^ (a >>> 15), 1 | a);
      t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
      return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
    };
  }
  const pick = (r, list) => list[Math.floor(r() * list.length)];
  const range = (a, b) => Array.from({ length: b - a + 1 }, (_, i) => String.fromCodePoint(a + i));

  // ── Zalgo: combining marks U+0300 to U+0359, above, through and below ─────
  const MIDDLE = range(0x334, 0x338);
  const BELOW = [...range(0x316, 0x319), ...range(0x31c, 0x320), ...range(0x323, 0x333), ...range(0x339, 0x33c), "\u0345", ...range(0x347, 0x349), ...range(0x34d, 0x34e), ...range(0x353, 0x356), "\u0359"];
  const ABOVE = [...range(0x300, 0x315), "\u031a", "\u031b", ...range(0x33d, 0x344), "\u0346", ...range(0x34a, 0x34c), ...range(0x350, 0x352), "\u0357", "\u0358"];
  // level 0..50: the most marks above and below one letter (each letter gets a random number up to it), plus one through the middle
  function zalgo(text, opt) {
    const o = Object.assign({ level: 15, above: true, middle: true, below: true, seed: 1 }, opt);
    const level = Math.max(0, Math.min(50, o.level | 0)), r = rng(o.seed);
    return T.graphemes(text).map((g) => {
      if (/^\s+$/.test(g) || !level) return g;
      let out = g;
      const add = (list, n) => { for (let i = 0; i < n; i++) out += pick(r, list); };
      if (o.middle) add(MIDDLE, 1);
      if (o.above) add(ABOVE, Math.floor(r() * (level + 1)));
      if (o.below) add(BELOW, Math.floor(r() * (level + 1)));
      return out;
    }).join("");
  }
  const ZALGO_PRESETS = { "Faint": 3, "Restless": 8, "Classic": 15, "Deep": 28, "Abyss": 50 };

  // ── letter styles ─────────────────────────────────────────────────────────
  const UPPER = "ABCDEFGHIJKLMNOPQRSTUVWXYZ", LOWER = "abcdefghijklmnopqrstuvwxyz", DIGITS = "0123456789";
  function alphabet(upper, lower, digit, holes) {
    const map = {};
    const put = (from, base) => { if (base != null) Array.from(from).forEach((c, i) => { map[c] = String.fromCodePoint(base + i); }); };
    put(UPPER, upper); put(LOWER, lower); put(DIGITS, digit);
    return Object.assign(map, holes || {});
  }
  const listed = (from, to) => { const m = {}, t = Array.from(to); Array.from(from).forEach((c, i) => { if (t[i]) m[c] = t[i]; }); return m; };
  const STYLE_MAPS = {
    "Fraktur": alphabet(0x1d504, 0x1d51e, null, { C: "ℭ", H: "ℌ", I: "ℑ", R: "ℜ", Z: "ℨ" }),
    "Bold fraktur": alphabet(0x1d56c, 0x1d586, null),
    "Script": alphabet(0x1d49c, 0x1d4b6, null, { B: "ℬ", E: "ℰ", F: "ℱ", H: "ℋ", I: "ℐ", L: "ℒ", M: "ℳ", R: "ℛ", e: "ℯ", g: "ℊ", o: "ℴ" }),
    "Bold script": alphabet(0x1d4d0, 0x1d4ea, null),
    "Double-struck": alphabet(0x1d538, 0x1d552, 0x1d7d8, { C: "ℂ", H: "ℍ", N: "ℕ", P: "ℙ", Q: "ℚ", R: "ℝ", Z: "ℤ" }),
    "Bold": alphabet(0x1d400, 0x1d41a, 0x1d7ce),
    "Italic": alphabet(0x1d434, 0x1d44e, null, { h: "ℎ" }),
    "Bold italic": alphabet(0x1d468, 0x1d482, null),
    "Sans": alphabet(0x1d5a0, 0x1d5ba, 0x1d7e2),
    "Sans bold": alphabet(0x1d5d4, 0x1d5ee, 0x1d7ec),
    "Monospace": alphabet(0x1d670, 0x1d68a, 0x1d7f6),
    "Small caps": listed(LOWER, "ᴀʙᴄᴅᴇꜰɢʜɪᴊᴋʟᴍɴᴏᴘǫʀꜱᴛᴜᴠᴡxʏᴢ"),
    "Fullwidth": Object.fromEntries(range(0x21, 0x7e).map((c) => [c, String.fromCodePoint(c.codePointAt(0) + 0xfee0)])),
    "Circled": alphabet(0x24b6, 0x24d0, null, Object.assign({ 0: "⓪" }, listed("123456789", "①②③④⑤⑥⑦⑧⑨"))),
    "Circled black": alphabet(0x1f150, 0x1f150, null),
    "Squared": alphabet(0x1f130, 0x1f130, null),
    "Squared black": alphabet(0x1f170, 0x1f170, null),
  };
  const FLIP = listed("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.,!?'\"()[]{}<>_&",
    "ɐqɔpǝɟƃɥᴉɾʞlɯuodbɹsʇnʌʍxʎz∀ᗺƆᗡƎℲ⅁HIſʞ˥WNOԀΌᴚS⊥∩ΛMX⅄Z0ƖᄅƐㄣϛ9ㄥ86˙'¡¿,„)(][}{><‾⅋");
  const MIRROR = listed("abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ()[]{}<>?",
    "ɒdɔbɘꟻǫʜiꞁʞlmnoqpɿƨƚuvwxyzAᙠƆᗡƎꟻᎮHIႱʞ⅃MИOꟼỌЯƧTUVWXYZ)(][}{><⸮");
  const mapped = (text, map) => Array.from(text, (c) => (map[c] !== undefined ? map[c] : c)).join("");
  const combine = (text, mark) => T.graphemes(text).map((g) => (/^\s+$/.test(g) ? g : g + mark)).join("");
  const STYLES = {};
  Object.keys(STYLE_MAPS).forEach((k) => { STYLES[k] = (t) => mapped(k === "Circled black" || k === "Squared" || k === "Squared black" ? t.toUpperCase() : t, STYLE_MAPS[k]); });
  STYLES["Upside down"] = (t) => T.graphemes(mapped(t, FLIP)).reverse().join("");
  STYLES["Mirrored"] = (t) => T.graphemes(mapped(t, MIRROR)).reverse().join("");
  STYLES["Struck through"] = (t) => combine(t, "\u0336");
  STYLES["Underlined"] = (t) => combine(t, "\u0332");

  // ── alphabets of the world ────────────────────────────────────────────────
  const RUNE_OF = { a: "ᚨ", b: "ᛒ", c: "ᚲ", d: "ᛞ", e: "ᛖ", f: "ᚠ", g: "ᚷ", h: "ᚺ", i: "ᛁ", j: "ᛃ", k: "ᚲ", l: "ᛚ", m: "ᛗ", n: "ᚾ", o: "ᛟ", p: "ᛈ", q: "ᚲ", r: "ᚱ", s: "ᛊ", t: "ᛏ", u: "ᚢ", v: "ᚢ", w: "ᚹ", x: "ᛪ", y: "ᛁ", z: "ᛉ" };
  const OGHAM_OF = listed("abcdefghijklmnopqrstuvwxyz", "ᚐᚁᚉᚇᚓᚃᚌᚆᚔᚈᚊᚂᚋᚅᚑᚚᚊᚏᚄᚈᚒᚃᚃᚕᚔᚎ");
  const runes = (t) => T.plain(t).toLowerCase().replace(/th/g, "ᚦ").replace(/ng/g, "ᛜ").replace(/[a-z]/g, (c) => RUNE_OF[c]);
  const ogham = (t) => "᚛" + mapped(T.plain(t).toLowerCase(), OGHAM_OF) + "᚜";

  // ── themed presets ────────────────────────────────────────────────────────
  // strength 1..100; `fx`: the effect tag that goes with it (inside nd-world only); `lossy`: the words cannot be read back from the result
  const letters = (text, r, fn) => T.graphemes(text).map((g, i) => (/^\s+$/.test(g) ? g : fn(g, i))).join("");
  const marks = (r, list, max) => { let s = ""; for (let n = Math.floor(r() * (max + 1)); n > 0; n--) s += pick(r, list); return s; };
  const LEET = { a: ["4", "@", "Λ"], b: ["8", "ß"], e: ["3", "Ξ", "€"], i: ["1", "!", "¦"], o: ["0", "Ø", "¤"], s: ["5", "$", "§"], t: ["7", "†"], g: ["9"], l: ["|", "£"], n: ["И", "η"], r: ["Я", "ґ"], u: ["µ", "Ц"], x: ["×", "Ж"] };
  const FRAGMENTS = ["[0xDEAD]", "[ERR::]", "//NULL", "<SIG_LOST>", "[%#]", "::0x1F", "{void}", "▌", "█▓▒", "╳"];
  const PRESETS = [
    { id: "eldritch", name: "Lovecraftian / eldritch", fx: "eldritch", lossy: false, about: "Restrained creeping marks, strange letterforms and a sigil or two.",
      run: (t, s, r) => {
        const body = letters(t, r, (g) => {
          const odd = r() < s / 160 ? mapped(g, pick(r, [STYLE_MAPS.Fraktur, STYLE_MAPS["Bold fraktur"]])) : g;
          return odd + marks(r, ["\u0353", "\u0329", "\u0345", "\u035a", "\u0330", "\u031e"], 1 + s / 30) + (r() < s / 220 ? pick(r, ["\u030a", "\u0352", "\u0351", "\u0357"]) : "");
        });
        const sigil = pick(r, ["⸸", "⍟", "☥", "🜏", "⛧", "✠"]);
        return s > 35 ? sigil + " " + body + " " + sigil : body;
      } },
    { id: "glitch", name: "Cyberpunk system glitch", fx: "glitch", lossy: true, about: "A corrupted terminal: swapped letters, block characters, error fragments, struck text.",
      run: (t, s, r) => {
        let out = letters(t, r, (g) => {
          const low = g.toLowerCase();
          let c = LEET[low] && r() < s / 140 ? pick(r, LEET[low]) : g;
          if (r() < s / 400) c += pick(r, ["▓", "▒", "░", "▚", "╱"]);
          if (r() < s / 250) c += "\u0336";
          return c;
        });
        const words = out.split(" ");
        out = words.map((w) => (r() < s / 300 ? w + " " + pick(r, FRAGMENTS) : w)).join(" ");
        return s > 60 ? pick(r, FRAGMENTS) + " " + out : out;
      } },
    { id: "interference", name: "Signal interference / static", fx: "static", lossy: true, about: "A bad channel: lost letters, noise and scan lines.",
      run: (t, s, r) => letters(t, r, (g) => {
        if (r() < s / 500) return pick(r, ["░", "▒", "▯", "▖"]);
        let c = g + (r() < s / 120 ? pick(r, MIDDLE) : "");
        if (r() < s / 350) c += pick(r, ["~", "≋", "-", "⌇"]);
        return c;
      }) },
    { id: "runic", name: "Ancient runic", fx: null, lossy: true, about: "Rewritten in Elder Futhark runes. Search still finds the words.",
      run: (t, s, r) => { const out = runes(t); return s > 70 ? "᛭ " + out.replace(/ /g, " ᛫ ") + " ᛭" : s > 40 ? out.replace(/ /g, " ᛫ ") : out; } },
    { id: "gothic", name: "Gothic / fraktur", fx: null, lossy: false, about: "Old black-letter script.",
      run: (t, s) => STYLES[s > 55 ? "Bold fraktur" : "Fraktur"](t) },
    { id: "whisper", name: "Ghostly whisper", fx: "whisper", lossy: true, about: "Small, faint capitals with a trace of breath above.",
      run: (t, s, r) => letters(STYLES["Small caps"](t), r, (g) => g + (r() < s / 160 ? pick(r, ["\u0313", "\u0314", "\u0307", "\u030a"]) : "")) },
    { id: "blood", name: "Blood and horror", fx: "bleed", lossy: false, about: "Letters that drip downwards.",
      run: (t, s, r) => letters(t, r, (g) => g + marks(r, ["\u0329", "\u0348", "\u0354", "\u0355", "\u0316", "\u0317", "\u0323"], s / 12)) },
    { id: "fae", name: "Fae / enchanted", fx: "fae", lossy: false, about: "A flowing hand with sparks about it.",
      run: (t, s, r) => {
        const body = STYLES["Bold script"](t);
        if (s < 20) return body;
        const spark = () => pick(r, ["✧", "⋆", "✦", "˚", "❀"]);
        return spark() + " " + (s > 60 ? body.split(" ").join(" " + spark() + " ") : body) + " " + spark();
      } },
    { id: "dossier", name: "Redacted military dossier", fx: null, lossy: true, about: "Typewriter capitals with words blacked out. Use the [redacted] effect to hide text a GM can still read.",
      run: (t, s, r) => {
        const words = t.split(" ").map((w) => (w && r() < s / 200 ? "█".repeat(Math.max(2, T.graphemes(w).length)) : STYLES.Monospace(w.toUpperCase())));
        return (s > 50 ? "▌CLASSIFIED▐ " : "") + words.join(" ");
      } },
    { id: "holo", name: "Holographic", fx: "holo", lossy: false, about: "Clean projected lettering with a sheen.",
      run: (t, s) => { const out = STYLES[s > 55 ? "Double-struck" : "Sans"](t); return s > 30 ? "⟦ " + out + " ⟧" : out; } },
  ];
  function preset(id, text, opt) {
    const p = PRESETS.find((x) => x.id === id);
    const o = Object.assign({ strength: 50, seed: 1 }, opt);
    return p.run(String(text), Math.max(1, Math.min(100, o.strength | 0)), rng(o.seed));
  }
  const withFx = (text, fx) => (fx && text ? "[" + fx + "]" + text + "[/" + fx + "]" : text);

  // ── back to plain ─────────────────────────────────────────────────────────
  const REVERSE = {};
  Object.values(STYLE_MAPS).forEach((m) => Object.entries(m).forEach(([k, v]) => { if (!/[\x21-\x7e]/.test(v) && !(v in REVERSE)) REVERSE[v] = k; }));
  // Marks out of a word when they are not ordinary accents: two or more on a letter, or one that no letter is normally written with.
  function cleanWord(word) {
    const gs = T.graphemes(word.normalize("NFD"));
    const odd = gs.some((g) => {
      const n = Array.from(g).filter((c) => /[\u0300-\u036f\u0483-\u0489\u20d0-\u20ff]/.test(c)).length;
      return n >= 2 || (n === 1 && Array.from(g.normalize("NFC")).length > 1);
    });
    return odd ? gs.map((g) => g.replace(/[\u0300-\u036f\u0483-\u0489\u1ab0-\u1aff\u1dc0-\u1dff\u20d0-\u20ff\ufe20-\ufe2f]/g, "")).join("").normalize("NFC") : word;
  }
  // From the text alone: marks, styled letters, runes and effect tags. What a lossy preset replaced cannot come back this way.
  function cleanUp(text) {
    let out = T.stripFx(String(text)).split(/(\s+)/).map(cleanWord).join("");
    out = T.plain(out);
    out = Array.from(out, (c) => REVERSE[c] || T.RUNES[c] || c).join("");
    return out.replace(/[᚛᚜᛭]/g, "").normalize("NFC");
  }
  // The originals of what this tool wrote, so "clean up" gives back exactly what was there (kept in this browser).
  const KEY = "ndTextHistory";
  function history() { try { return JSON.parse(root.localStorage.getItem(KEY) || "[]"); } catch (e) { return []; } }
  function remember(made, original) {
    if (!root.localStorage || made === original) return;
    try { root.localStorage.setItem(KEY, JSON.stringify([[made, original]].concat(history().filter((h) => h[0] !== made)).slice(0, 60))); } catch (e) { /* full or private */ }
  }
  const originalOf = (made) => { const h = history().find((x) => x[0] === made); return h ? h[1] : null; };

  // ── symbols and sigils ────────────────────────────────────────────────────
  const SYMBOLS = ("⛧:inverted pentagram sigil|⛤:pentagram star sigil|⸸:inverted cross dagger|☥:ankh life egypt|✠:maltese cross order|☦:orthodox cross|✝:latin cross|☨:lorraine cross|⚚:caduceus staff|⚕:healer staff|☤:hermes staff|" +
    "☉:sun gold alchemy|☽:moon silver crescent|☾:waning moon|☿:mercury quicksilver|♀:venus copper|♂:mars iron|♃:jupiter tin|♄:saturn lead|♅:uranus|♆:neptune trident|♇:pluto|" +
    "♈:aries|♉:taurus|♊:gemini|♋:cancer|♌:leo|♍:virgo|♎:libra|♏:scorpio|♐:sagittarius|♑:capricorn|♒:aquarius|♓:pisces|⛎:ophiuchus serpent|☊:north node dragon head|☋:south node dragon tail|" +
    "🜁:air alchemy element|🜂:fire alchemy element|🜃:earth alchemy element|🜄:water alchemy element|🜍:sulfur alchemy|🜔:salt alchemy|🜏:black sulfur|🜛:silver alchemy|🜚:gold alchemy|🜖:vitriol|🝆:mercury sublimate|🝳:month alchemy|" +
    "☠:skull death poison|☢:radiation|☣:biohazard plague|⚠:warning danger|⚔:crossed swords war|⚒:hammer pick dwarf|⚙:gear machine|⚖:scales law justice|⚓:anchor harbour|⚛:atom science|☯:yin yang balance|☮:peace|☸:dharma wheel|☪:star and crescent|✡:star of david|🕱:skull bones|" +
    "★:star black|☆:star white|✦:four pointed star|✧:spark|✶:six pointed star|✷:eight pointed star|✺:sunburst|❂:circled sun|⍟:star in circle|⊛:seal|◈:diamond in diamond|◉:eye circle|⊙:eye sun|👁:eye watcher|⌬:benzene ring|⎔:hexagon|⏣:hexagon ring|⌘:command knot|⌖:target crosshair|⏻:power|⏚:ground|" +
    "†:dagger|‡:double dagger|§:section|¶:paragraph pilcrow|※:reference mark|⁂:asterism|❦:floral heart|❧:hedera leaf|☙:reversed floral|⸙:stem|" +
    "ᚠ:rune fehu wealth|ᚢ:rune uruz strength|ᚦ:rune thurisaz thorn giant|ᚨ:rune ansuz god|ᚱ:rune raidho journey|ᚲ:rune kenaz torch|ᚷ:rune gebo gift|ᚹ:rune wunjo joy|ᚺ:rune hagalaz hail|ᚾ:rune nauthiz need|ᛁ:rune isa ice|ᛃ:rune jera year|ᛇ:rune eihwaz yew|ᛈ:rune perthro fate|ᛉ:rune algiz protection|ᛊ:rune sowilo sun|ᛏ:rune tiwaz victory|ᛒ:rune berkano birch|ᛖ:rune ehwaz horse|ᛗ:rune mannaz man|ᛚ:rune laguz water|ᛜ:rune ingwaz|ᛞ:rune dagaz day|ᛟ:rune othala home|" +
    "░:light shade static|▒:medium shade|▓:dark shade|█:full block redaction|▌:left half block|▐:right half block|▚:quadrant glitch|╳:box cross|╱:box slash|┼:box plus|╬:double box|⌁:electric arrow|⚡:lightning|⟁:triangle in triangle|⟡:concave diamond|⟦:white bracket left|⟧:white bracket right|⌈:ceiling left|⌋:floor right|∴:therefore|∵:because|∞:infinity|∅:void empty set|Ω:omega end|Ψ:psi mind|Δ:delta change|λ:lambda")
    .split("|").map((x) => { const i = x.indexOf(":"); return { ch: x.slice(0, i), name: x.slice(i + 1) }; });
  const findSymbols = (q) => { const words = String(q || "").toLowerCase().split(/\s+/).filter(Boolean); return SYMBOLS.filter((s) => words.every((w) => s.name.includes(w) || s.ch === w)); };

  const api = { rng, zalgo, ZALGO_PRESETS, STYLES, runes, ogham, PRESETS, preset, withFx, cleanUp, remember, originalOf, SYMBOLS, findSymbols, ABOVE, BELOW, MIDDLE };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  root.ndTextStyles = api;
  if (typeof document === "undefined") return;

  // ── the dialog, also the page /text-styles ────────────────────────────────
  const el = (tag, attrs, ...kids) => {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (k === "text") e.textContent = v;
      else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
      else if (v !== false && v != null) e.setAttribute(k, v === true ? "" : v);
    }
    e.append(...kids.filter(Boolean));
    return e;
  };
  // what the user typed is not for the interface translator
  const own = (e) => { e.setAttribute("data-i18n-skip", ""); return e; };
  const FX = ["glitch", "whisper", "flicker", "bleed", "runic", "redacted", "static", "holo", "fae", "eldritch", "spill"];

  // The dialog closes on Apply, so the way back sits by the field, until the field is typed in again.
  function offerUndo(field, before, after) {
    const old = field.ndUndo;
    if (old) old();
    const btn = el("button", { type: "button", class: "nd-ts-button nd-ts-undo", text: "↶ Undo" });
    const drop = () => { btn.remove(); field.removeEventListener("input", typed); field.ndUndo = null; };
    const typed = () => { if (field.value !== after) drop(); };
    btn.addEventListener("click", () => {
      drop();
      field.value = before;
      field.dispatchEvent(new Event("input", { bubbles: true }));
      field.focus();
    });
    field.addEventListener("input", typed);
    field.ndUndo = drop;
    (field.closest(".form-group") || field.parentNode).appendChild(btn);
  }

  // field: the input or textarea the tool writes into (null: standalone); host: where to build it in the page (null: a dialog)
  function open(field, host) {
    const markdown = !!field && (field.tagName === "TEXTAREA" || field.name === "summary");
    const standalone = !field;
    const start = field ? field.selectionStart : 0, end = field ? field.selectionEnd : 0;
    // the selection, else the whole field
    const from = field && end > start ? start : 0, to = field ? (end > start ? end : field.value.length) : 0;
    const selected = field ? field.value.slice(from, to) : "";
    let seed = 1 + Math.floor(Math.random() * 1e9), tab = "Presets", chosen = "eldritch", style = "Fraktur", script = "Runes";

    const input = own(el("textarea", { class: "nd-ts-in", rows: "3", "aria-label": "Your text", placeholder: "Type or paste text here" }));
    input.value = selected;
    const output = own(el("textarea", { class: "nd-ts-out", rows: "4", "aria-label": "Result" }));
    const preview = own(el("div", { class: "nd-ts-preview nd-ts-live", "aria-live": "polite" }));
    const note = el("p", { class: "nd-ts-note", role: "status" });
    const panel = el("div", { class: "nd-ts-panel" });
    const strength = el("input", { type: "range", min: "1", max: "100", value: "50", "aria-label": "Strength" });
    const level = el("input", { type: "range", min: "0", max: "50", value: "15", "aria-label": "Zalgo strength" });
    const levelOut = el("output", { text: "15" });
    const check = (label, on) => { const c = el("input", { type: "checkbox" }); c.checked = on; c.addEventListener("change", make); return [c, el("label", { class: "nd-ts-check" }, c, el("span", { text: label }))]; };
    const [above, aboveBox] = check("Above", true), [middle, middleBox] = check("Middle", true), [below, belowBox] = check("Below", true);
    const [useFx, useFxBox] = check("Add the effect (inside nd-world only)", true);
    strength.addEventListener("input", make);
    level.addEventListener("input", () => { levelOut.textContent = level.value; make(); });
    input.addEventListener("input", make);
    // typing or pasting marked text into the result reads it back to plain
    output.addEventListener("input", () => { input.value = cleanUp(output.value); show(output.value); });

    const source = () => input.value;
    const reroll = () => el("button", { type: "button", class: "nd-ts-btn", text: "🎲 Re-roll", onclick: () => { seed = 1 + Math.floor(Math.random() * 1e9); make(); } });

    function show(text) {
      preview.textContent = "";
      const p = tab === "Presets" ? PRESETS.find((x) => x.id === chosen) : null;
      const fx = p && p.fx && markdown && useFx.checked ? p.fx : p && p.fx && standalone ? p.fx : null;
      const span = el("span", { class: fx ? "nd-fx nd-fx-" + fx : "", text });
      preview.append(span);
    }
    function make() {
      const t = source();
      let out = null;
      if (tab === "Presets") out = t ? preset(chosen, t, { strength: +strength.value, seed }) : "";
      else if (tab === "Zalgo") out = zalgo(t, { level: +level.value, above: above.checked, middle: middle.checked, below: below.checked, seed });
      else if (tab === "Letters") out = STYLES[style](t);
      else if (tab === "Alphabets") out = script === "Runes" ? runes(t) : ogham(t);
      if (out === null) return;
      output.value = out;
      show(out);
      note.textContent = lossy() ? "These letters cannot be read back from the result alone. Undo, or Clean up on this device, restores your words." : "";
    }
    const lossy = () => (tab === "Presets" && PRESETS.find((x) => x.id === chosen).lossy) || tab === "Alphabets";

    function write(text) {
      if (!field) return;
      const before = field.value;
      field.focus();
      field.setSelectionRange(from, to);
      // the browser's own undo keeps working where this is accepted
      if (!document.execCommand("insertText", false, text) || field.value === before) field.setRangeText(text, from, to, "select");
      field.dispatchEvent(new Event("input", { bubbles: true }));
      offerUndo(field, before, field.value);
    }
    function apply() {
      let text = output.value;
      const p = tab === "Presets" ? PRESETS.find((x) => x.id === chosen) : null;
      if (p && p.fx && markdown && useFx.checked) text = withFx(text, p.fx);
      if (!text) return;
      remember(text, selected || input.value);
      write(text);
      close();
    }
    function clean() {
      const known = originalOf(input.value) || originalOf(output.value);
      const text = known != null ? known : cleanUp(input.value);
      input.value = text; output.value = text; preview.textContent = text;
      note.textContent = known != null ? "Your original text is back." : "Marks, styled letters and effect tags removed. Swapped letters and symbols stay.";
    }

    const copy = el("button", { type: "button", class: "nd-ts-btn", text: "📋 Copy", onclick: () => {
      remember(output.value, input.value);
      const done = () => { note.textContent = "Copied. Letters and marks travel anywhere; effects show only inside nd-world."; };
      if (navigator.clipboard && navigator.clipboard.writeText) navigator.clipboard.writeText(output.value).then(done, () => { output.select(); document.execCommand("copy"); done(); });
      else { output.select(); document.execCommand("copy"); done(); }
    } });

    function chips(names, current, onPick) {
      return el("div", { class: "nd-ts-chips" }, ...names.map((n) => el("button", { type: "button", class: "nd-ts-chip" + (n[0] === current ? " on" : ""), "aria-pressed": n[0] === current ? "true" : "false", text: n[1], onclick: () => onPick(n[0]) })));
    }
    function draw() {
      panel.textContent = "";
      note.textContent = "";
      tabs.querySelectorAll("button").forEach((b) => b.setAttribute("aria-selected", b.dataset.tab === tab ? "true" : "false"));
      if (tab === "Presets") {
        const p = PRESETS.find((x) => x.id === chosen);
        panel.append(chips(PRESETS.map((x) => [x.id, x.name]), chosen, (id) => { chosen = id; draw(); }),
          el("p", { class: "nd-ts-about", text: p.about }),
          el("div", { class: "nd-ts-row" }, el("label", { class: "nd-ts-grow" }, el("span", { text: "Strength" }), strength), reroll()),
          el("p", { class: "nd-ts-about", text: p.fx ? "Letters and marks survive copy and paste. The effect shows only inside nd-world." : "Everything here survives copy and paste." }),
          );
        if (p.fx && markdown) panel.append(useFxBox);
      } else if (tab === "Zalgo") {
        panel.append(chips(Object.keys(ZALGO_PRESETS).map((k) => [k, k]), Object.keys(ZALGO_PRESETS).find((k) => ZALGO_PRESETS[k] === +level.value), (k) => { level.value = ZALGO_PRESETS[k]; levelOut.textContent = level.value; draw(); }),
          el("div", { class: "nd-ts-row" }, el("label", { class: "nd-ts-grow" }, el("span", { text: "Strength" }), level, levelOut), reroll()),
          el("div", { class: "nd-ts-row" }, aboveBox, middleBox, belowBox),
          el("p", { class: "nd-ts-about", text: "Paste marked text into the result box to read it back." }));
      } else if (tab === "Letters") {
        panel.append(chips(Object.keys(STYLES).map((k) => [k, k]), style, (k) => { style = k; draw(); }));
      } else if (tab === "Alphabets") {
        panel.append(chips([["Runes", "Runes (Elder Futhark)"], ["Ogham", "Ogham"]], script, (k) => { script = k; draw(); }));
      } else if (tab === "Symbols") {
        const grid = el("div", { class: "nd-ts-symbols" });
        const q = el("input", { type: "search", placeholder: "Search symbols: moon, rune, skull…", "aria-label": "Search symbols" });
        const fill = () => {
          grid.textContent = "";
          findSymbols(q.value).forEach((s) => grid.append(own(el("button", { type: "button", class: "nd-ts-symbol", title: s.name, "aria-label": s.name, text: s.ch, onclick: () => {
            const at = output.selectionStart || output.value.length;
            output.value = output.value.slice(0, at) + s.ch + output.value.slice(output.selectionEnd || at);
            output.setSelectionRange(at + s.ch.length, at + s.ch.length);
            show(output.value);
          } }))));
        };
        q.addEventListener("input", fill);
        panel.append(q, grid);
        fill();
        output.value = input.value;
      } else if (tab === "Effects") {
        const row = (tag, label) => el("button", { type: "button", class: "nd-ts-chip", onclick: () => {
          output.value = withFx(input.value, tag);
          preview.textContent = "";
          preview.append(el("span", { class: tag === "redacted" ? "nd-redacted is-open" : "nd-fx nd-fx-" + tag, text: input.value }));
        } }, el("span", { text: label }));
        const box = el("div", { class: "nd-ts-chips" }, ...FX.map((f) => row(f, f)),
          ...["red", "gold", "cyan", "violet"].map((c) => el("button", { type: "button", class: "nd-ts-chip", text: c, onclick: () => { output.value = "[color=" + c + "]" + input.value + "[/color]"; preview.textContent = ""; preview.append(el("span", { style: "color:" + c, text: input.value })); } })));
        const fonts = el("div", { class: "nd-ts-chips" });
        fetch("/api/text/fonts", { credentials: "same-origin" }).then((r) => (r.ok ? r.json() : { fonts: [] })).then((d) => {
          (d.fonts || []).forEach((f) => fonts.append(own(el("button", { type: "button", class: "nd-ts-chip nd-font", style: "font-family:'ndf-" + f.name + "'", text: f.name, onclick: () => {
            output.value = "[font=" + f.name + "]" + input.value + "[/font]"; preview.textContent = ""; preview.append(el("span", { class: "nd-font", style: "font-family:'ndf-" + f.name + "'", text: input.value }));
          } }))));
        }).catch(() => {});
        panel.append(el("p", { class: "nd-ts-about", text: "Effects are drawn by nd-world. The text underneath stays plain, searchable and readable aloud. Redacted text is not sent to players." }), box, fonts);
      }
      make();
    }

    const names = ["Presets", "Zalgo", "Letters", "Alphabets", "Symbols"].concat(markdown || standalone ? ["Effects"] : []);
    const tabs = el("div", { class: "nd-ts-tabs", role: "tablist" }, ...names.map((n) => el("button", { type: "button", role: "tab", "data-tab": n, text: n, onclick: () => { tab = n; draw(); } })));
    const actions = el("div", { class: "nd-ts-row nd-ts-actions" },
      field ? el("button", { type: "button", class: "nd-ts-btn primary", text: "Apply", onclick: apply }) : null,
      copy, el("button", { type: "button", class: "nd-ts-btn", text: "Clean up to plain text", onclick: clean }));
    const box = el("div", { class: "nd-ts", role: host ? "region" : "dialog", "aria-modal": host ? false : "true", "aria-label": "Text styles" },
      el("div", { class: "nd-ts-head" }, el("h2", { text: "Text styles" }), host ? null : el("button", { type: "button", class: "nd-ts-btn", "aria-label": "Close", text: "✕", onclick: () => close() })),
      tabs, el("label", {}, el("span", { text: "Your text" }), input), panel,
      el("label", {}, el("span", { text: "Result" }), output), el("p", { class: "nd-ts-about", text: "Preview" }), preview, note, actions);
    const wrap = host ? box : el("div", { class: "nd-ts-backdrop" }, box);
    const onKey = (e) => { if (e.key === "Escape") close(); };
    function close() { if (host) return; wrap.remove(); document.removeEventListener("keydown", onKey); if (field) field.focus(); }
    if (!host) {
      wrap.addEventListener("mousedown", (e) => { if (e.target === wrap) close(); });
      document.addEventListener("keydown", onKey);
    }
    (host || document.body).appendChild(wrap);
    draw();
    return { close };
  }

  api.open = open;
  const host = document.getElementById("nd-text-styles-page");
  if (host) open(null, host);
})(typeof window !== "undefined" ? window : globalThis);
