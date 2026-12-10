/* Keeps fixed/sticky bottom bars above the phone keyboard by publishing --kb-inset (px). */
(function (root) {
  "use strict";
  function keyboardInset(layoutHeight, vvHeight, vvOffsetTop) {
    return Math.max(0, Math.round(layoutHeight - vvHeight - vvOffsetTop));
  }
  function start() {
    const vv = root.visualViewport;
    if (!vv || typeof document === "undefined") return;
    function update() {
      const inset = keyboardInset(root.innerHeight, vv.height, vv.offsetTop);
      document.documentElement.style.setProperty("--kb-inset", inset + "px");
    }
    vv.addEventListener("resize", update);
    vv.addEventListener("scroll", update);
    update();
  }
  const api = { keyboardInset: keyboardInset };
  if (typeof module !== "undefined" && module.exports) module.exports = api;
  start();
})(typeof window !== "undefined" ? window : globalThis);
