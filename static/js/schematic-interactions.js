"use strict";

// Fixed schematic interaction protocol for the player map.  Keeping the
// action and target names here (and mirroring them in Rust) prevents arbitrary
// action dispatch while giving every browser control one replay/revision shape.
(function (root) {
  const ACTIONS = Object.freeze({
    DOOR: "door",
    BREAK: "break",
    MOVE_ELEMENT: "move-element",
    BODY_VISIBILITY: "body-visibility",
    SELF_VISIBILITY: "self-visibility",
    DROP_ITEM: "drop-item",
    MOVE_TOKEN: "move-token",
    PICKUP_ITEM: "pickup-item",
    BUY_ITEM: "buy-item",
  });

  function actionFromString(value) {
    if (typeof value !== "string") return null;
    return Object.values(ACTIONS).includes(value) ? value : null;
  }

  function operationId(value) {
    if (value == null) return null;
    if (typeof value !== "string") throw new Error("operation_id must be text");
    if (!value.length || value.length > 96 || !/^[-_.A-Za-z0-9]+$/.test(value)) {
      throw new Error("operation_id is invalid");
    }
    return value;
  }

  function newOperationId() {
    if (typeof crypto !== "undefined" && crypto.randomUUID) return "op-" + crypto.randomUUID();
    return "op-" + Date.now().toString(36) + "-" + Math.random().toString(36).slice(2, 12);
  }

  function exactRevision(body, key) {
    if (!body || typeof body !== "object" || !Object.prototype.hasOwnProperty.call(body, key)) return null;
    const value = body[key];
    if (typeof value !== "number" || !Number.isInteger(value)) throw new Error(key + " must be an integer");
    return value;
  }

  function sceneRevision(body) {
    if (!body || typeof body !== "object") return null;
    for (const key of ["scene_rev", "rev", "scene_revision"]) {
      if (Object.prototype.hasOwnProperty.call(body, key)) return exactRevision(body, key);
    }
    return null;
  }

  function staleScene(sent, current) {
    return sent != null && sent !== current;
  }

  function finitePosition(body) {
    if (!body || typeof body !== "object") return null;
    if (typeof body.x !== "number" || typeof body.y !== "number") return null;
    if (!Number.isFinite(body.x) || !Number.isFinite(body.y)) return null;
    return { x: body.x, y: body.y };
  }

  function targetFor(action, body) {
    action = actionFromString(action);
    if (!action || !body || typeof body !== "object") return null;
    const text = (value) => typeof value === "string" && value.trim()
      ? value.trim().slice(0, 160) : null;
    if (action === ACTIONS.DOOR || action === ACTIONS.BREAK) {
      const wall = text(body.wall_id) || text(body.target_id);
      if (wall) return { kind: "wall", id: wall };
      const element = text(body.element_id) || text(body.body_id) || text(body.token_id);
      if (element) return { kind: "element", id: element };
    }
    if (action === ACTIONS.MOVE_ELEMENT || action === ACTIONS.BODY_VISIBILITY) {
      const element = text(body.element_id) || text(body.target_id) || text(body.token_id) || text(body.body_id);
      return element ? { kind: "element", id: element } : null;
    }
    if (action === ACTIONS.SELF_VISIBILITY) {
      const token = text(body.token_id) || text(body.element_id) || text(body.target_id) || text(body.body_id);
      if (token) return { kind: "token", id: token };
      if (Number.isInteger(body.pc_id)) return { kind: "character", id: String(body.pc_id) };
    }
    if (action === ACTIONS.DROP_ITEM) {
      const loot = text(body.lid) || text(body.loot_id) || text(body.item_id) || text(body.element_id);
      if (loot) return { kind: "loot", id: loot };
      const name = text(body.name);
      return name ? { kind: "loot", id: name.slice(0, 120) } : null;
    }
    if (action === ACTIONS.MOVE_TOKEN) {
      const token = text(body.token_id) || text(body.element_id) || text(body.target_id);
      return token ? { kind: "token", id: token } : null;
    }
    if (action === ACTIONS.PICKUP_ITEM) {
      const item = text(body.token_id) || text(body.element_id) || text(body.target_id);
      return item ? { kind: "loot", id: item } : null;
    }
    if (action === ACTIONS.BUY_ITEM) {
      const merchant = text(body.token_id) || text(body.merchant_id) || text(body.target_id) || text(body.element_id);
      if (merchant) return { kind: "merchant", id: merchant + ":" + (text(body.stock_id) || text(body.item_id) || "*") };
    }
    return null;
  }

  function requestBody(action, body) {
    action = actionFromString(action);
    if (!action) throw new Error("Unknown schematic interaction");
    const target = targetFor(action, body);
    if (!target) throw new Error("Missing interaction target");
    const payload = Object.assign({}, body);
    payload.operation_id = operationId(payload.operation_id) || newOperationId();
    return payload;
  }

  const api = {
    ACTIONS,
    actionFromString,
    operationId,
    newOperationId,
    exactRevision,
    sceneRevision,
    staleScene,
    finitePosition,
    targetFor,
    requestBody,
  };
  root.ndSchematicInteractions = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof window !== "undefined" ? window : globalThis);
