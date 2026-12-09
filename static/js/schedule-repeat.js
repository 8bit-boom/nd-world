(function (root) {
  "use strict";

  function localDateTime(date) {
    const pad = (n) => String(n).padStart(2, "0");
    return date.getFullYear() + "-" + pad(date.getMonth() + 1) + "-" + pad(date.getDate()) +
      "T" + pad(date.getHours()) + ":" + pad(date.getMinutes());
  }

  function repeatedValues(first, intervalWeeks, count) {
    if (!first || ![1, 2].includes(Number(intervalWeeks))) return [];
    const start = new Date(first);
    if (Number.isNaN(start.getTime())) return [];
    const total = Math.max(1, Math.min(12, Number(count) || 1));
    const out = [];
    for (let i = 0; i < total; i += 1) {
      const next = new Date(start.getTime());
      next.setDate(start.getDate() + i * Number(intervalWeeks) * 7);
      out.push(localDateTime(next));
    }
    return out;
  }

  function addGeneratedRows(container) {
    const existing = container.querySelector("input");
    const first = existing && existing.value;
    const repeat = document.getElementById("sch-repeat-interval");
    const count = document.getElementById("sch-repeat-count");
    const error = document.getElementById("sch-new-err");
    if (!first) {
      if (error) error.textContent = "Pick the first date and time, then generate repeats.";
      return;
    }
    container.querySelectorAll('[data-schedule-generated="1"]').forEach((row) => row.remove());
    const values = repeatedValues(first, repeat.value, count.value).slice(1);
    values.forEach((value) => {
      const present = Array.from(container.querySelectorAll("input")).some((input) => input.value === value);
      if (!present) {
        container.dispatchEvent(new CustomEvent("nd-add-schedule-slot", { detail: { value, generated: true } }));
      }
    });
  }

  root.ndScheduleRepeat = { repeatedValues, addGeneratedRows };
  if (typeof module !== "undefined" && module.exports) module.exports = root.ndScheduleRepeat;
})(typeof window !== "undefined" ? window : globalThis);
