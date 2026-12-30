import assert from "node:assert/strict";
import { test } from "node:test";

import { describeError, isHarmless } from "./errors.ts";

test("describeError", () => {
  const error = new TypeError("no such thing");
  const text = describeError(error);
  assert.ok(text.startsWith("TypeError: no such thing"));
  assert.equal(text.split("no such thing").length, 2);
  assert.equal(describeError("plain"), "plain");
  assert.equal(describeError({ code: 3 }), '{"code":3}');
  assert.equal(describeError(undefined), "undefined");
  const loop: { self?: unknown } = {};
  loop.self = loop;
  assert.equal(describeError(loop), "[object Object]");
});

test("isHarmless", () => {
  assert.ok(isHarmless("ResizeObserver loop completed with undelivered notifications."));
  assert.ok(!isHarmless("Uncaught TypeError: x"));
});
