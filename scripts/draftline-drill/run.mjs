#!/usr/bin/env node
// Live Draftline drills: real CutReady debug app, real git, Auditaur-observed.
//
//   node scripts/draftline-drill/run.mjs [--only S01,S02] [--group core]
//        [--attach <isolated drill session file>] [--keep] [--report <path>]
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { parseEnv } from "node:util";
import { ownsIsolatedProfile, setup, teardown } from "../auditaur-drill-fixture.mjs";
import { AppSession, activeCutReadySession } from "./app.mjs";
import { DrillContext } from "./context.mjs";
import { fakeGitHub } from "./fakeGitHub.mjs";
import { standalone } from "./fixtures.mjs";
import { scenarios } from "./scenarios/index.mjs";

const FIXTURE_PREFIX = "cutready-draftline-drill-";
const args = parseArgs(process.argv.slice(2));
const reportPath = resolve(args.report ?? "target/draftline-drill-report.json");
const root = mkdtempSync(join(tmpdir(), FIXTURE_PREFIX));
const log = (line) => console.log(line);
const app = new AppSession({ sessionFile: join(root, ".auditaur-session.json"), log });
const report = { startedAt: new Date().toISOString(), root, scenarios: [] };

const selected = scenarios.filter((s) =>
  (!args.only || args.only.split(",").includes(s.id))
  && (!args.group || s.group === args.group)
  && (!args.attach || !s.restartsApp));

const wanted = typeof args.only === "string" ? args.only.split(",") : [];
const unknown = wanted.filter((id) => !scenarios.some((s) => s.id === id));
if (args.group && !scenarios.some((s) => s.group === args.group)) unknown.push(`group ${args.group}`);
if (unknown.length || !selected.length) {
  console.error(unknown.length ? `Unknown: ${unknown.join(", ")}` : "No scenarios selected.");
  rmSync(root, { recursive: true, force: true });
  process.exit(2);
}

mkdirSync(dirname(reportPath), { recursive: true });
let ownsProfile = false;
let exitCode = 0;
try {
  process.env.CUTREADY_GITHUB_API_BASE = await fakeGitHub.start();
  if (args.attach) {
    await app.attach(args.attach);
    const startup = await app.eval(`window.__TAURI_INTERNALS__.invoke("get_startup_project_path")`);
    if (!ownsIsolatedProfile(startup)) throw new Error("--attach requires an app launched by an isolated Auditaur fixture.");
  } else {
    const active = activeCutReadySession();
    if (active) throw new Error(`A CutReady Auditaur session is already running (pid ${active.pid}); close it before running drills.`);
    const envFile = join(root, "drill.env");
    setup({ prefix: FIXTURE_PREFIX }, envFile);
    ownsProfile = true;
    Object.assign(process.env, parseEnv(readFileSync(envFile, "utf8")));
    const home = standalone(join(root, "_home"));
    await app.launch(home.folder);
  }

  for (const scenario of selected) {
    const dir = join(root, scenario.id);
    mkdirSync(dir, { recursive: true });
    const ctx = new DrillContext({ app, root: dir, log, options: args });
    const started = Date.now();
    log(`\n${scenario.id} ${scenario.title}`);
    let error = null;
    try {
      await scenario.run(ctx);
    } catch (err) {
      error = String(err?.stack ?? err);
      log(`    ! ${String(err?.message ?? err)}`);
    }
    const failed = ctx.checks.filter((c) => !c.ok);
    const status = error || failed.length ? "failed" : "passed";
    report.scenarios.push({
      id: scenario.id,
      group: scenario.group,
      title: scenario.title,
      status,
      seconds: Math.round((Date.now() - started) / 1000),
      checks: ctx.checks,
      notes: ctx.notes,
      error,
    });
    writeReport();
    if (!args.attach && !(await alive(app))) {
      log("    app is gone; relaunching");
      app.stop();
      await app.launch(standalone(join(root, `_home-${scenario.id}`)).folder);
    }
  }
} catch (err) {
  report.error = String(err?.stack ?? err);
  console.error(err);
  exitCode = 1;
} finally {
  app.stop();
  fakeGitHub.stop();
  // Attached sessions' fixtures restore their own profile after their app stops.
  if (ownsProfile) teardown();
  report.finishedAt = new Date().toISOString();
  writeReport();
  if (!args.keep) rmSync(root, { recursive: true, force: true });
}

const failed = report.scenarios.filter((s) => s.status === "failed");
log(`\n${report.scenarios.length - failed.length}/${report.scenarios.length} scenarios passed. Report: ${reportPath}`);
for (const s of failed) {
  log(`  ✗ ${s.id} ${s.title}`);
  for (const c of s.checks.filter((x) => !x.ok)) log(`      - ${c.label}`);
  if (s.error) log(`      ! ${s.error.split("\n")[0]}`);
}
process.exitCode = exitCode || (failed.length ? 1 : 0);

function writeReport() {
  writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
}

async function alive(session) {
  try {
    await session.eval("true", { timeoutMs: 15_000 });
    return true;
  } catch {
    return false;
  }
}

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i += 1) {
    const key = argv[i].replace(/^--/, "");
    const next = argv[i + 1];
    if (next === undefined || next.startsWith("--")) out[key] = true;
    else { out[key] = next; i += 1; }
  }
  return out;
}
