// Playwright fixtures that run every test against its own real Hespa daemon in
// replay mode (`hespa daemon run --replay builtin:e2e`).
//
// Isolation: each test gets a fresh temp root (data dir, config.toml, HOME/XDG
// dirs and a bot workspace) and a daemon bound to 127.0.0.1:<HESPA_E2E_PORT +
// worker parallel index>. Tests in one worker run one after another, so a port is
// never shared by two live daemons. The daemon is stopped and the temp root
// deleted after the test (its log is attached to the report when a test fails).

import { spawn, type ChildProcess } from "node:child_process";
import { closeSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, realpathSync, rmSync } from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { test as base, expect, type TestInfo } from "@playwright/test";

const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../../..");
const DEFAULT_PORT = 17690;
const SCENARIO = process.env.HESPA_E2E_SCENARIO || "builtin:e2e";

/** `HESPA_BIN`, else `<CARGO_TARGET_DIR or <repo>/target>/debug/hespa`. */
export function hespaBinary(): string {
  if (process.env.HESPA_BIN) return path.resolve(process.env.HESPA_BIN);
  const target = process.env.CARGO_TARGET_DIR
    ? path.resolve(REPO_ROOT, process.env.CARGO_TARGET_DIR)
    : path.join(REPO_ROOT, "target");
  return path.join(target, "debug", process.platform === "win32" ? "hespa.exe" : "hespa");
}

function daemonPort(parallelIndex: number): number {
  const raw = process.env.HESPA_E2E_PORT;
  const basePort = raw ? Number(raw) : DEFAULT_PORT;
  if (!Number.isInteger(basePort) || basePort < 1024 || basePort > 65_000) {
    throw new Error(`HESPA_E2E_PORT must be an integer port between 1024 and 65000, got "${raw}"`);
  }
  const port = basePort + parallelIndex;
  if (port === 7420) {
    throw new Error("Refusing to bind the e2e daemon to 7420 (the default production port)");
  }
  return port;
}

function assertPortFree(port: number): Promise<void> {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.once("error", (err) =>
      reject(new Error(`127.0.0.1:${port} is already in use (${err.message}); set HESPA_E2E_PORT to a free base port`))
    );
    srv.listen(port, "127.0.0.1", () => srv.close(() => resolve()));
  });
}

export type HespaDaemon = {
  /** Base URL of the daemon's Web PWA, e.g. `http://127.0.0.1:17690`. */
  url: string;
  /** Absolute path of an empty directory to use as a bot workspace. */
  workspace: string;
  /** The daemon's data directory (`--data-dir`). */
  dataDir: string;
};

type Running = HespaDaemon & { child: ChildProcess; root: string; logPath: string };

function exited(child: ChildProcess): Promise<void> {
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  return new Promise((resolve) => child.once("exit", () => resolve()));
}

async function startDaemon(port: number, demo: boolean): Promise<Running> {
  const bin = hespaBinary();
  if (!existsSync(bin)) {
    throw new Error(
      `Hespa binary not found at ${bin}. Build it with \`cargo build -p hespa-cli\` (or run \`make e2e\`), or point HESPA_BIN at a binary.`
    );
  }
  await assertPortFree(port);

  const root = realpathSync(mkdtempSync(path.join(os.tmpdir(), "hespa-e2e-")));
  const dataDir = path.join(root, "data");
  const home = path.join(root, "home");
  const workspace = path.join(root, "workspace");
  for (const dir of [dataDir, home, workspace]) mkdirSync(dir, { recursive: true });
  const logPath = path.join(root, "daemon.log");

  // Never inherit HESPA_* settings from the developer's shell, and keep HOME/XDG
  // inside the temp root so nothing outside it is read or written.
  const env: NodeJS.ProcessEnv = Object.fromEntries(
    Object.entries(process.env).filter(([key]) => !key.startsWith("HESPA_") && !key.startsWith("XDG_"))
  );
  Object.assign(env, {
    HOME: home,
    XDG_CONFIG_HOME: path.join(home, ".config"),
    XDG_DATA_HOME: path.join(home, ".local", "share"),
    XDG_CACHE_HOME: path.join(home, ".cache"),
    XDG_STATE_HOME: path.join(home, ".local", "state"),
    HESPA_DATA_DIR: dataDir,
    HESPA_CONFIG: path.join(root, "config.toml"),
    HESPA_DISABLE_AUTOUPDATE: "1",
    HESPA_DISABLE_UPDATE_CHECK: "1",
  });

  const logFd = openSync(logPath, "a");
  const child = spawn(
    bin,
    // `--demo` is replay mode plus seeded sample bots, threads, Kanban cards and Needs-You items.
    ["--data-dir", dataDir, "daemon", "run", ...(demo ? ["--demo"] : ["--replay", SCENARIO]), "--bind", `127.0.0.1:${port}`],
    { cwd: root, env, stdio: ["ignore", logFd, logFd] }
  );
  closeSync(logFd);

  const url = `http://127.0.0.1:${port}`;
  const running: Running = { url, workspace, dataDir, child, root, logPath };
  try {
    await waitForReady(running);
    if (demo) await waitForDemoSeed(running);
  } catch (err) {
    const log = readLog(logPath);
    await stopDaemon(running);
    throw new Error(`${(err as Error).message}\n--- daemon log ---\n${log}`, { cause: err });
  }
  return running;
}

/**
 * `--demo` seeds its sample data right after the listener is up; wait for the daemon's
 * "demo ready" log line so pages never load mid-seed (bots appearing one by one).
 */
async function waitForDemoSeed({ logPath }: Running): Promise<void> {
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    if (readLog(logPath).includes("Hespa demo ready")) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error("hespa --demo did not finish seeding within 30s");
}

async function waitForReady({ url, child }: Running): Promise<void> {
  const deadline = Date.now() + 30_000;
  let spawnError: Error | null = null;
  child.once("error", (err) => (spawnError = err));
  while (Date.now() < deadline) {
    if (spawnError) throw spawnError;
    if (child.exitCode !== null || child.signalCode !== null) {
      throw new Error(`hespa daemon exited early (code ${child.exitCode}, signal ${child.signalCode})`);
    }
    try {
      const res = await fetch(`${url}/health`, { signal: AbortSignal.timeout(1_000) });
      if (res.ok) {
        const health = (await res.json()) as { claude_version?: string };
        // Guard against talking to some other daemon on this port.
        if (!String(health.claude_version ?? "").startsWith("replay")) {
          throw new Error(`${url} is not a replay daemon (health: ${JSON.stringify(health)})`);
        }
        return;
      }
    } catch (err) {
      if ((err as Error).message.includes("not a replay daemon")) throw err;
      // Not listening yet.
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`hespa daemon did not become ready at ${url} within 30s`);
}

async function stopDaemon({ child, root }: Running): Promise<void> {
  if (child.exitCode === null && child.signalCode === null) {
    child.kill("SIGTERM");
    const killed = await Promise.race([
      exited(child).then(() => true),
      new Promise<boolean>((r) => setTimeout(() => r(false), 10_000)),
    ]);
    if (!killed) {
      child.kill("SIGKILL");
      await exited(child);
    }
  }
  rmSync(root, { recursive: true, force: true });
}

function readLog(logPath: string): string {
  try {
    return readFileSync(logPath, "utf8");
  } catch {
    return "(no daemon log)";
  }
}

async function attachLog(testInfo: TestInfo, logPath: string): Promise<void> {
  if (testInfo.status !== testInfo.expectedStatus) {
    await testInfo.attach("daemon.log", { body: readLog(logPath), contentType: "text/plain" });
  }
}

type Fixtures = {
  /** Start the daemon with `--demo` (seeded sample data) instead of an empty replay daemon. */
  hespaDemo: boolean;
  hespa: HespaDaemon;
  pageErrors: Error[];
  /** CPU slowdown factor for the page (0 or 1: none). */
  cpuSlowdown: number;
  cpuThrottle: void;
};

export const test = base.extend<Fixtures>({
  hespaDemo: [false, { option: true }],
  hespa: async ({ hespaDemo }, use, testInfo) => {
    const running = await startDaemon(daemonPort(testInfo.parallelIndex), hespaDemo);
    try {
      await use({ url: running.url, workspace: running.workspace, dataDir: running.dataDir });
    } finally {
      await attachLog(testInfo, running.logPath);
      await stopDaemon(running);
    }
  },
  baseURL: async ({ hespa }, use) => {
    await use(hespa.url);
  },
  // Slows the page's CPU n-fold (Chromium) to reproduce slow CI runners: per test with
  // `test.use({ cpuSlowdown: n })`, for a whole run with `HESPA_E2E_CPU_THROTTLE=<n>`.
  cpuSlowdown: [Number(process.env.HESPA_E2E_CPU_THROTTLE || 0), { option: true }],
  cpuThrottle: [
    async ({ page, cpuSlowdown }, use) => {
      if (cpuSlowdown > 1) {
        const cdp = await page.context().newCDPSession(page);
        await cdp.send("Emulation.setCPUThrottlingRate", { rate: cpuSlowdown });
      }
      await use();
    },
    { auto: true },
  ],
  // Any uncaught exception in the page fails the test.
  pageErrors: [
    async ({ page }, use) => {
      const errors: Error[] = [];
      page.on("pageerror", (err) => errors.push(err));
      await use(errors);
      expect(
        errors.map((e) => e.stack || e.message),
        "uncaught page errors"
      ).toEqual([]);
    },
    { auto: true },
  ],
});

export { expect };
