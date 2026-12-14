import assert from "node:assert/strict";
import test from "node:test";
import { describeRequests, describeStatus, formatCode, typedCode } from "../src/lib/signin.mjs";

test("a six digit code is shown in two groups", () => {
  assert.equal(formatCode("482913"), "482 913");
  assert.equal(formatCode("12"), "12");
});

test("each answer of the poll has a page state", () => {
  assert.deepEqual(describeStatus({ state: "pending", expires_in: 90 }), { kind: "waiting", seconds: 90 });
  const hex = "ab".repeat(32);
  assert.deepEqual(describeStatus({ state: "approved", url: `http://localhost:3000/api/local/login/${hex}` }), {
    kind: "signed-in",
    path: `/api/local/login/${hex}`,
  });
  assert.equal(describeStatus({ state: "denied" }).kind, "failed");
  assert.match(describeStatus({ state: "expired" }).text, /ran out of time/);
  assert.equal(describeStatus(null).kind, "failed");
});

test("an approval without the sign-in link is not trusted", () => {
  assert.equal(describeStatus({ state: "approved" }).kind, "failed");
  assert.equal(describeStatus({ state: "approved", url: "https://evil.test/" }).kind, "failed");
  assert.equal(describeStatus({ state: "approved", url: "/api/local/login/short" }).kind, "failed");
  assert.equal(describeStatus({ state: "approved", url: `/api/local/login/${"ab".repeat(32)}/x` }).kind, "failed");
});

test("the owner only sees well-formed requests", () => {
  const id = "0123456789abcdef";
  const list = { requests: [{ id, code: "000123", expires_in: 40 }, { id: "zz" }, { code: "654321" }, null] };
  assert.deepEqual(describeRequests(list), [{ id, seconds: 40 }]);
  assert.deepEqual(describeRequests(undefined), []);
});

test("only six typed digits count as the code", () => {
  assert.equal(typedCode("482 913"), "482913");
  assert.equal(typedCode(" 482-913 "), "482913");
  assert.equal(typedCode("48291"), null);
  assert.equal(typedCode("4829130"), null);
  assert.equal(typedCode(undefined), null);
});
