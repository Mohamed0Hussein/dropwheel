import assert from "node:assert/strict";
import { test } from "node:test";

import { formatTime, parseTime } from "./time.ts";

test("formatTime", () => {
  assert.equal(formatTime(0), "0:00.0");
  assert.equal(formatTime(83.456), "1:23.5");
  assert.equal(formatTime(59.96), "1:00.0");
  assert.equal(formatTime(3723.4), "1:02:03.4");
});

test("parseTime reads what formatTime writes, and plain seconds", () => {
  for (const s of [0, 0.3, 59.9, 83.5, 3723.4]) assert.ok(Math.abs((parseTime(formatTime(s)) ?? -1) - s) < 1e-6);
  assert.equal(parseTime("83,5"), 83.5);
  assert.equal(parseTime(" 1:5 "), 65);
  for (const bad of ["", "x", "1:", ":5", "-3", "1.5:00", "1:2:3:4"]) assert.equal(parseTime(bad), null);
});
