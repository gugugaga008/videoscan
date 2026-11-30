// Run: node src/verify-v11-ui.mjs
// Lightweight M7 checks using the installed TypeScript compiler. No new dependencies.
// UI helpers run unchanged. Only the native IPC boundary is stubbed to test reporting failures.
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const root = dirname(fileURLToPath(import.meta.url));
const cache = new Map();
const reports = [];
let desktop = true;
let reportFailure = null;
const apiStub = { isDesktop: () => desktop, reportFrontendError: async (...args) => { reports.push(args); if (reportFailure) throw reportFailure; } };
function loadTs(filename) {
  const path = resolve(root, filename);
  if (path === resolve(root, "api.ts")) return { api: apiStub };
  if (cache.has(path)) return cache.get(path).exports;
  const module = { exports: {} };
  cache.set(path, module);
  const { outputText } = ts.transpileModule(readFileSync(path, "utf8"), { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.CommonJS } });
  new Function("require", "module", "exports", outputText)(specifier => loadTs(resolve(dirname(path), `${specifier}.ts`)), module, module.exports);
  return module.exports;
}
const filters = loadTs("components/library/filters.ts");
const progress = loadTs("components/queue/progress.ts");
const errors = loadTs("components/queue/taskErrors.ts");
const frontend = loadTs("components/common/frontendErrors.ts");
const zh = loadTs("i18n/zh-CN.ts").default;
const en = loadTs("i18n/en-US.ts").default;
let count = 0;
async function check(name, run) { await run(); count++; console.log(`PASS ${name}`); }
const video = (id, patch = {}) => ({ id, filename: `${id}.mp4`, filePath: `E:/footage/${id}.mp4`, sourceFolder: "E:/footage", projectId: "p1", status: "idle", meta: { duration: 30 }, starred: false, manualTags: [], detailResults: [], updatedAt: "2026-01-01", ...patch });
const fixtures = [
  video("short", { starred: true, manualTags: ["sea", "travel"] }),
  video("minute", { status: "completed", manualTags: ["sea"], meta: { duration: 60 } }),
  video("five", { status: "error", meta: { duration: 300 }, sourceFolder: "E:/footage/sub" }),
  video("long", { status: "overviewing", meta: { duration: 301 }, projectId: "p2" }),
  video("unknown", { meta: null, sourceFolder: "E:/footage-other", projectId: "default" }),
];
const defaults = { query: "", status: "all", starred: false, tags: [], duration: "all", sort: "filename" };
const ids = items => items.map(item => item.id).sort();
await check("folder and project scopes respect separators, case, and folder boundaries", () => {
  assert.equal(filters.isInFolder(fixtures[0], "e:\\FOOTAGE\\"), true);
  assert.equal(filters.isInFolder(fixtures[2], "E:/footage"), true);
  assert.equal(filters.isInFolder(fixtures[4], "E:/footage"), false);
  assert.deepEqual(ids(fixtures.filter(item => filters.inLibraryScope(item, { kind: "project", id: "p2" }))), ["long"]);
  assert.deepEqual(ids(fixtures.filter(item => filters.inLibraryScope(item, { kind: "starred" }))), ["short"]);
  assert.deepEqual(ids(fixtures.filter(item => filters.inLibraryScope(item, { kind: "recent" }))), ["minute"]);
  assert.deepEqual(ids(fixtures.filter(item => filters.inLibraryScope(item, { kind: "unassigned" }))), ["unknown"]);
});
await check("status filters include queued/running and resumable failures", () => {
  for (const status of ["queued", "running", "extracting", "overviewing", "detailing", "enriching"]) assert.equal(filters.libraryStatus(status), "active");
  for (const status of ["error", "failed"]) assert.equal(filters.libraryStatus(status), "failed");
  assert.deepEqual(ids(filters.filterLibraryVideos(fixtures, { ...defaults, status: "failed" })), ["five"]);
  assert.deepEqual(ids(filters.filterLibraryVideos(fixtures, { ...defaults, status: "completed" })), ["minute"]);
});
await check("duration boundaries are exact; unknown durations do not leak into ranges", () => {
  assert.deepEqual(ids(filters.filterLibraryVideos(fixtures, { ...defaults, duration: "short" })), ["short"]);
  assert.deepEqual(ids(filters.filterLibraryVideos(fixtures, { ...defaults, duration: "medium" })), ["five", "minute"]);
  assert.deepEqual(ids(filters.filterLibraryVideos(fixtures, { ...defaults, duration: "long" })), ["long"]);
  assert.equal(filters.filterLibraryVideos(fixtures, defaults).length, 5);
});
await check("favorite, AND-tag and search filters compose without changing the source list", () => {
  assert.deepEqual(ids(filters.filterLibraryVideos(fixtures, { ...defaults, starred: true, tags: ["sea", "travel"], query: "SHORT" })), ["short"]);
  assert.equal(filters.filterLibraryVideos(fixtures, { ...defaults, tags: ["sea", "missing"] }).length, 0);
  assert.deepEqual(fixtures.map(item => item.id), ["short", "minute", "five", "long", "unknown"]);
});
await check("select-all and retained selection contain only currently visible IDs", () => {
  const visible = filters.filterLibraryVideos(fixtures, { ...defaults, tags: ["sea"] });
  const visibleIds = new Set(visible.map(item => item.id));
  const selected = new Set(fixtures.map(item => item.id));
  assert.deepEqual([...filters.intersectSelection(selected, visibleIds)].sort(), ["minute", "short"]);
  assert.equal(selected.size, 5);
  const narrowed = new Set(filters.filterLibraryVideos(fixtures, { ...defaults, starred: true }).map(item => item.id));
  assert.deepEqual([...filters.intersectSelection(visibleIds, narrowed)], ["short"]);
  assert.equal(filters.intersectSelection(selected, new Set()).size, 0);
});
const task = { id: "task1", videoId: "video1", taskKind: "full", status: "running", currentStage: "overview", progress: .2, createdAt: "2026-01-01T00:00:00.000Z", updatedAt: "2026-01-01T00:00:10.000Z", lastStatusNote: null };
const event = (patch = {}) => ({ taskId: task.id, videoId: task.videoId, stage: "overview", level: "info", progress: .2, timestamp: "2026-01-01T00:00:10.000Z", message: "Processing", ...patch });
await check("retry notices produce live, nonnegative countdowns and clear after response or stage changes", () => {
  const notice = event({ level: "warn", message: "第 2/3 次重试 · HTTP 429 Too Many Requests，8 秒后重试…" });
  const retry = errors.taskRetryState(task, [notice]);
  assert.ok(retry);
  assert.equal(retry.attempt, "2/3");
  assert.equal(errors.retrySecondsRemaining(retry, Date.parse(notice.timestamp)), 8);
  assert.equal(errors.retrySecondsRemaining(retry, Date.parse(notice.timestamp) + 7500), 1);
  assert.equal(errors.retrySecondsRemaining(retry, Date.parse(notice.timestamp) + 10000), 0);
  assert.equal(errors.taskRetryState({ ...task, status: "failed" }, [notice]), null);
  assert.equal(errors.taskRetryState(task, [notice, event({ stage: "detail", timestamp: "2026-01-01T00:00:20.000Z" })]), null);
  assert.equal(errors.taskRetryState(task, [notice, event({ streamChunk: "received", timestamp: "2026-01-01T00:00:20.000Z" })]), null);
  const fallback = errors.taskRetryState({ ...task, lastStatusNote: notice.message }, []);
  assert.equal(errors.retrySecondsRemaining(fallback, Date.parse(task.updatedAt)), 8);
  assert.equal(errors.retrySecondsRemaining({ until: null }, Date.now()), null);
});
await check("task error categories preserve the full reason and point to actionable settings", () => {
  assert.equal(errors.diagnoseTaskError("Request failed: HTTP 401 Unauthorized").actionTarget, "settings:providers");
  assert.equal(errors.diagnoseTaskError("HTTP 429 Too Many Requests").actionTarget, "settings:concurrency");
  assert.equal(errors.diagnoseTaskError("HTTP 404 model_not_found").actionTarget, "settings:routing");
  assert.equal(errors.diagnoseTaskError("ffmpeg exit code 1").actionTarget, "settings:deps");
  assert.equal(errors.diagnoseTaskError("SQLite permission denied").actionTarget, "settings:storage");
});
await check("stream chunks merge losslessly, stay per-task, and final snapshots replace partial JSON", () => {
  let list = [];
  const full = "真实流式输出".repeat(700);
  for (const character of full) list = progress.appendProgressEvent(list, event({ stage: "enrich", streamChunk: character }));
  assert.equal(list.length, 1);
  assert.equal(list[0].streamChunk, full);
  list = progress.appendProgressEvent(list, event({ taskId: "task2", stage: "enrich", streamChunk: "other" }));
  list = progress.appendProgressEvent(list, event({ stage: "enrich", streamChunk: "final summary", progress: 1 }));
  assert.equal(list.length, 2);
  assert.equal(list.at(-1).streamChunk, "final summary");
  assert.equal(list[0].streamChunk, "other");
  assert.equal(progress.belongsToTask(event({ taskId: "old-task" }), task), false);
  assert.equal(progress.belongsToTask(event({ timestamp: "2025-01-01" }), task), false);
});
await check("temporary extraction/detail paths are rejected; data URLs and committed paths survive", () => {
  for (const path of ["E:/cache/.extract_123/frames/01.jpg", "E:\\cache\\.extract_123\\frames\\01.jpg", "E:/cache/.detail_123/a.jpg"]) assert.equal(progress.stablePreview(path), "");
  assert.equal(progress.stablePreview("data:image/jpeg;base64,test"), "data:image/jpeg;base64,test");
  assert.equal(progress.stablePreview("E:/cache/frames/01.jpg"), "E:/cache/frames/01.jpg");
});
await check("frontend reports redact known keys, headers, JSON credentials and URL tokens", async () => {
  frontend.setFrontendSecrets(["custom-header-value", "plain-provider-key"]);
  const raw = 'Bearer sk-testcredential123 "apiKey":"json-secret"?token=query-secret&x=1 plain-provider-key custom-header-value';
  const safe = frontend.sanitizeFrontendError(raw);
  for (const secret of ["sk-testcredential123", "json-secret", "query-secret", "plain-provider-key", "custom-header-value"]) assert.equal(safe.includes(secret), false);
  reportFailure = null;
  assert.equal((await frontend.reportFrontendFailure("ui:test-success", new Error(raw), { apiKey: "context-secret" })).status, "saved");
  assert.equal(reports.at(-1).join(" ").includes("context-secret"), false);
  assert.equal(reports.at(-1)[0], "ui:test-success");
});
await check("missing M8 IPC and rejected reports never claim persistence or reject recursively", async () => {
  reportFailure = "Command report_frontend_error not found";
  assert.equal((await frontend.reportFrontendFailure("ui:test-unavailable", "test error")).status, "unavailable");
  reportFailure = new Error("Storage unavailable");
  assert.equal((await frontend.reportFrontendFailure("ui:test-failed", "test error")).status, "failed");
  desktop = false;
  assert.equal((await frontend.reportFrontendFailure("ui:test-browser", "test error")).status, "unavailable");
});
function files(dir) { return readdirSync(dir, { withFileTypes: true }).flatMap(entry => entry.isDirectory() ? files(resolve(dir, entry.name)) : [resolve(dir, entry.name)]); }
await check("main Chinese/English keys and interpolation variables are complete and identical", () => {
  assert.deepEqual(Object.keys(zh).sort(), Object.keys(en).sort());
  for (const key of Object.keys(zh)) {
    assert.ok(zh[key] && en[key], key);
    const variables = text => [...text.matchAll(/\{(\w+)\}/g)].map(match => match[1]).sort();
    assert.deepEqual(variables(zh[key]), variables(en[key]), key);
  }
  const localMessages={...loadTs("components/queue/scheduleMessages.ts").scheduleMessages,...loadTs("components/settings/m8Messages.ts").m8Messages};
  for(const[key,pair]of Object.entries(localMessages)){assert.ok(pair.zh&&pair.en,`${key}: local languages`);assert.deepEqual([...pair.zh.matchAll(/\{(\w+)\}/g)].map(m=>m[1]).sort(),[...pair.en.matchAll(/\{(\w+)\}/g)].map(m=>m[1]).sort(),key);}
  const scope = files(root).filter(path => /(?:App\.tsx|components[\\/](?:library|queue|tags)[\\/].*\.tsx|common[\\/](?:ErrorBoundary|Lightbox|VideoCard)\.tsx)$/.test(path));
  for (const path of scope) {
    const text = readFileSync(path, "utf8");
    const source = ts.createSourceFile(path, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    function visit(node) {
      if (ts.isCallExpression(node) && node.expression.getText(source) === "t" && node.arguments[0] && ts.isStringLiteral(node.arguments[0])) assert.ok(zh[node.arguments[0].text]||localMessages[node.arguments[0].text], `${path}: missing ${node.arguments[0].text}`);
      ts.forEachChild(node, visit);
    }
    visit(source);
  }
  for (const state of ["pending", "active", "done"]) assert.ok(en[`anim.state.${state}`]);
  for (const state of ["pending", "saved", "unavailable", "failed"]) assert.ok(en[`recovery.report.${state}`]);
  for (const status of ["all", "pending", "active", "completed", "failed"]) assert.ok(en[`library.filter.${status}`]);
  for (const category of ["auth", "rateLimit", "model", "timeout", "storage", "codec", "ffmpeg", "network", "response", "config", "api", "unknown"]) assert.ok(en[`queue.error.${category}`] && en[`queue.fix.${category}`]);
});
await check("source red lines: no demo state/catalog/CSS and no bare img outside SafeImage", () => {
  for (const path of files(root).filter(path => /\.(tsx?|css)$/.test(path))) {
    const text = readFileSync(path, "utf8");
    assert.equal(/onDemo|demoToken|demo-frame|anim\.(?:demo|stopDemo)|--demo-hue/.test(text), false, path);
    if (!path.endsWith("SafeImage.tsx")) assert.equal(/<img\b/.test(text), false, path);
  }
  const app = readFileSync(resolve(root, "App.tsx"), "utf8");
  assert.ok(app.includes("api.deleteVideos(") && !app.includes("api.deleteVideo("));
  assert.ok(app.includes('window.addEventListener("unhandledrejection"') && app.includes('window.addEventListener("error"'));
  assert.ok(app.includes("appendProgressEvent") && app.includes("api.onCoversUpdated"));
  const css = readFileSync(resolve(root, "styles/v11.css"), "utf8");
  assert.match(css, /max-width:\s*1280px/);
  assert.match(css, /grid-template-columns:\s*44px 72px minmax\(220px, 1\.8fr\) minmax\(180px, 260px\) 92px 156px/);
});
console.log(`v1.1 frontend verification: ${count} checks passed`);
