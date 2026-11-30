// Run with: node src/components/studio/verify-studio.mjs
// Pure behavior tests: no backend, model, file, or media API is mocked.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const root = new URL("./", import.meta.url);
async function loadPure(filename) {
  const source = readFileSync(new URL(filename, root), "utf8");
  const { outputText } = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } });
  return import(`data:text/javascript;base64,${Buffer.from(outputText).toString("base64")}`);
}
const utils = await loadPure("utils.ts");
const { diffPhrases } = await loadPure("diff.ts");
const { studioMessages, studioZhCN, studioEnUS } = await loadPure("messages.ts");
let count = 0;
function check(name, run) { run(); count++; console.log(`PASS ${name}`); }

check("timestamp parsing accepts hours and fractional seconds, and rejects malformed time", () => {
  assert.equal(utils.parseTime("01:02:03.5"), 3723.5);
  assert.equal(utils.parseTime(" 03:12 "), 192);
  assert.equal(utils.parseTime("192.75"), 192.75);
  for (const text of ["", "-1", "Infinity", "1e9", "1:60", "1:2:60", "1.5:20", "1:2:3:4", "abc"]) assert.equal(utils.parseTime(text), null, text);
  assert.equal(utils.clock(3723.5), "1:02:03");
  assert.equal(utils.clock(Number.NaN), "00:00");
});
check("clickable citations preserve content and reject invalid seconds", () => {
  const input = "片头[00:05]，细节[01:02:03]；错误[00:65]和普通文字。";
  const parts = utils.timestampParts(input);
  assert.equal(parts.map(part => part.text).join(""), input);
  assert.deepEqual(parts.filter(part => part.sec !== undefined).map(part => part.sec), [5, 3723]);
});
check("range validation excludes reversed, negative, nonfinite, and out of bounds clips", () => {
  assert.equal(utils.validRange(0, 10, 10), true);
  for (const [start, end] of [[-1, 5], [4, 4], [6, 5], [0, 10.1], [NaN, 5], [0, Infinity]]) assert.equal(utils.validRange(start, end, 10), false);
  assert.equal(utils.clampTime(-5, 100), 0);
  assert.equal(utils.clampTime(110, 100), 100);
});
check("segment saves validate every field including disabled ranges and duplicate IDs", () => {
  const segment = { id: "segment-a", label: "标牌", reason: "读取文字", startSec: 1, endSec: 3, priority: "high", enabled: true };
  assert.equal(utils.validSegments([segment], 10), true);
  for (const patch of [{ id: "" }, { label: " " }, { reason: "" }, { priority: "invalid" }, { startSec: NaN }, { endSec: 11 }, { enabled: false, endSec: -2 }]) assert.equal(utils.validSegments([{ ...segment, ...patch }], 10), false);
  assert.equal(utils.validSegments([segment, { ...segment }], 10), false);
  assert.equal(utils.validSegments([], 10), true);
});
check("playback picks overlapping detail cards, respects exclusive end, and clears gaps", () => {
  const stories = [
    { id: "timeline", kind: "timeline", startSec: 0, endSec: 20 },
    { id: "highlight", kind: "highlight", startSec: 5, endSec: 15 },
    { id: "detail", kind: "detail", startSec: 8, endSec: 10 },
  ];
  assert.equal(utils.activeStory(stories, 9)?.id, "detail");
  assert.equal(utils.activeStory(stories, 10)?.id, "highlight");
  assert.equal(utils.activeStory(stories, 19)?.id, "timeline");
  assert.equal(utils.activeStory(stories, 20), undefined);
});
check("Chinese phrase LCS marks new findings without changing final text", () => {
  const before = "路牌写着「京都」。";
  const after = "路牌写着「京都」。菜单价格为1280日元。";
  const parts = diffPhrases(before, after);
  assert.equal(parts.map(part => part.text).join(""), after);
  assert.equal(parts.filter(part => part.added).map(part => part.text).join(""), "菜单价格为1280日元。");
  assert.deepEqual(diffPhrases(before, before), [{ text: before, added: false }]);
  assert.deepEqual(diffPhrases(before, ""), []);
  assert.deepEqual(diffPhrases("", after), [{ text: after, added: true }]);
});
check("English diff preserves ordinary words and handles removed wording", () => {
  const after = "A blue boat sails across the river.";
  const parts = diffPhrases("A boat sails on the river.", after);
  assert.equal(parts.map(part => part.text).join(""), after);
  const added = parts.filter(part => part.added).map(part => part.text).join("");
  assert.ok(added.includes("blue"));
  assert.ok(added.includes("across"));
  assert.equal(added.includes("boat"), false);
});
check("long report LCS is bounded and preserves Unicode and all final text", () => {
  const before = "竹林与小船。".repeat(2400);
  const after = `${before}黄昏有金色水面。`;
  const parts = diffPhrases(before, after);
  assert.equal(parts.map(part => part.text).join(""), after);
  assert.ok(parts.some(part => part.added));
});
check("Chinese and English dictionaries match and contain every literal t key", () => {
  assert.deepEqual(Object.keys(studioZhCN).sort(), Object.keys(studioEnUS).sort());
  for (const [key, value] of Object.entries(studioMessages)) {
    assert.ok(value.zh, `${key} missing Chinese`);
    assert.ok(value.en, `${key} missing English`);
    assert.deepEqual(Array.from(value.zh.matchAll(/\{(\w+)\}/g), match => match[1]).sort(), Array.from(value.en.matchAll(/\{(\w+)\}/g), match => match[1]).sort(), key);
  }
  for (const filename of readdirSync(root).filter(name => name.endsWith(".tsx"))) {
    const text = readFileSync(new URL(filename, root), "utf8");
    const source = ts.createSourceFile(filename, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    function visit(node) {
      if (ts.isCallExpression(node) && node.expression.getText(source) === "t" && node.arguments[0] && ts.isStringLiteral(node.arguments[0])) assert.ok(studioMessages[node.arguments[0].text], `${filename}: missing ${node.arguments[0].text}`);
      if (ts.isJsxText(node)) assert.equal(/[\p{L}\p{Script=Han}]/u.test(node.text.trim()), false, `${filename}: hardcoded JSX text ${node.text}`);
      ts.forEachChild(node, visit);
    }
    visit(source);
    assert.ok(text.includes("useI18n(studioMessages)"), `${filename}: local i18n dictionary not used`);
    assert.equal(/invoke(?:<[^>]+>)?\(\s*["']run_(?:extract|overview|detail|full|batch)/.test(text), false, `${filename}: bypasses the queue`);
  }
});
console.log(`Studio verification: ${count} checks passed (${fileURLToPath(root)})`);
