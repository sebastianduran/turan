import * as vscode from "vscode";
import { ChildProcess, execFile, spawn } from "child_process";
import * as path from "path";

type Status = "working" | "waiting" | "idle" | "exited";

interface Agent {
  id: string;
  harness: string;
  harness_name: string;
  pid: number;
  command: string;
  cwd: string | null;
  status: Status;
  cpu: number;
  memory_mb: number;
  uptime_secs: number;
  last_event: string | null;
  last_message: string | null;
}

interface Workspace {
  name: string;
  root: string;
  tabs: { name: string; command?: string }[];
}

interface HarnessInfo {
  id: string;
  name: string;
  command: string;
  installed: boolean;
}

const cfg = () => vscode.workspace.getConfiguration("turan");
const bin = () => cfg().get<string>("path") || "turan";
const folder = () => vscode.workspace.workspaceFolders?.[0]?.uri.fsPath;

function run(args: string[]): Promise<string> {
  return new Promise((resolve, reject) => {
    execFile(bin(), args, { cwd: folder(), windowsHide: true }, (err, stdout, stderr) =>
      err ? reject(new Error(stderr || err.message)) : resolve(stdout),
    );
  });
}

function dur(s: number): string {
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  return `${Math.floor(s / 3600)}h${String(Math.floor((s % 3600) / 60)).padStart(2, "0")}m`;
}

const LABEL: Record<Status, string> = {
  working: "trabajando",
  waiting: "espera input",
  idle: "inactivo",
  exited: "terminado",
};

const ICON: Record<Status, vscode.ThemeIcon> = {
  working: new vscode.ThemeIcon("loading~spin", new vscode.ThemeColor("charts.yellow")),
  waiting: new vscode.ThemeIcon("bell-dot", new vscode.ThemeColor("charts.red")),
  idle: new vscode.ThemeIcon("pass-filled", new vscode.ThemeColor("charts.green")),
  exited: new vscode.ThemeIcon("circle-outline"),
};

// ───────────────────────────── Agentes ─────────────────────────────

class AgentsProvider implements vscode.TreeDataProvider<Agent> {
  private agents: Agent[] = [];
  private proc?: ChildProcess;
  private buf = "";
  private prev = new Map<string, Status>();
  private restartTimer?: NodeJS.Timeout;
  private warned = false;
  private readonly emitter = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.emitter.event;
  readonly onDidUpdate = new vscode.EventEmitter<Agent[]>();

  start() {
    this.stop();
    const ms = Math.max(500, cfg().get<number>("pollMs") ?? 2000);
    const p = spawn(bin(), ["agents", "--json", "--watch", String(ms)], { windowsHide: true });
    this.proc = p;
    p.stdout?.setEncoding("utf8");
    p.stdout?.on("data", (chunk: string) => {
      this.buf += chunk;
      let nl: number;
      while ((nl = this.buf.indexOf("\n")) >= 0) {
        const line = this.buf.slice(0, nl).trim();
        this.buf = this.buf.slice(nl + 1);
        if (line) this.update(line);
      }
    });
    p.on("error", (e) => {
      if (!this.warned) {
        this.warned = true;
        vscode.window
          .showWarningMessage(`turan: no se encontró el binario '${bin()}' (${e.message}).`, "Configurar ruta")
          .then((a) => a && vscode.commands.executeCommand("workbench.action.openSettings", "turan.path"));
      }
    });
    p.on("exit", () => {
      if (this.proc === p) this.restartTimer = setTimeout(() => this.start(), 5000);
    });
  }

  stop() {
    clearTimeout(this.restartTimer);
    const p = this.proc;
    this.proc = undefined;
    p?.kill();
    this.buf = "";
  }

  private update(line: string) {
    let agents: Agent[];
    try {
      agents = JSON.parse(line);
    } catch {
      return;
    }
    if (cfg().get<boolean>("notifyOnWaiting")) {
      for (const a of agents) {
        const before = this.prev.get(a.id);
        if (a.status === "waiting" && before && before !== "waiting") {
          const where = a.cwd ? path.basename(a.cwd) : `pid ${a.pid}`;
          vscode.window.showInformationMessage(`${a.harness_name} (${where}) espera tu respuesta`);
        }
      }
    }
    this.prev = new Map(agents.map((a) => [a.id, a.status]));
    this.agents = agents;
    this.emitter.fire();
    this.onDidUpdate.fire(agents);
  }

  getTreeItem(a: Agent): vscode.TreeItem {
    const item = new vscode.TreeItem(a.harness_name);
    item.id = a.id;
    item.iconPath = ICON[a.status] ?? ICON.idle;
    const where = a.cwd ? path.basename(a.cwd) : "";
    item.description = `${LABEL[a.status] ?? a.status} · ${where} · ${dur(a.uptime_secs)}`;
    const md = new vscode.MarkdownString(undefined, true);
    md.appendMarkdown(`**${a.harness_name}** — ${LABEL[a.status] ?? a.status}\n\n`);
    md.appendMarkdown(`- PID: \`${a.pid}\`\n- CPU: ${a.cpu.toFixed(1)}% · RAM: ${a.memory_mb} MB\n`);
    if (a.cwd) md.appendMarkdown(`- Carpeta: \`${a.cwd}\`\n`);
    if (a.last_event) md.appendMarkdown(`- Último evento: \`${a.last_event}\`\n`);
    if (a.last_message) md.appendMarkdown(`\n> ${a.last_message.replace(/\n/g, " ")}\n`);
    item.tooltip = md;
    item.contextValue = "agent";
    return item;
  }

  getChildren(): Agent[] {
    return this.agents;
  }
}

// ──────────────────────────── Workspaces ───────────────────────────

class WorkspacesProvider implements vscode.TreeDataProvider<Workspace> {
  private readonly emitter = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.emitter.event;

  refresh() {
    this.emitter.fire();
  }

  getTreeItem(w: Workspace): vscode.TreeItem {
    const item = new vscode.TreeItem(w.name);
    item.iconPath = new vscode.ThemeIcon("window");
    item.description = `${w.tabs.length} pestañas · ${w.root}`;
    item.tooltip = w.tabs.map((t) => `• ${t.name}${t.command ? ` → ${t.command}` : ""}`).join("\n");
    item.command = { command: "turan.openWorkspace", title: "Abrir", arguments: [w.name] };
    return item;
  }

  async getChildren(): Promise<Workspace[]> {
    try {
      return JSON.parse(await run(["ws", "list", "--json"]));
    } catch {
      return [];
    }
  }
}

// ───────────────────────────── Comandos ────────────────────────────

function openTuran(args: string[] = [], name = "turan"): vscode.Terminal {
  const t = vscode.window.createTerminal({
    name,
    shellPath: bin(),
    shellArgs: args,
    cwd: folder(),
    iconPath: new vscode.ThemeIcon("hubot"),
  });
  t.show();
  return t;
}

async function launchAgent() {
  let hs: HarnessInfo[] = [];
  try {
    hs = JSON.parse(await run(["harnesses", "--json"]));
  } catch (e) {
    vscode.window.showErrorMessage(`turan: ${(e as Error).message}`);
    return;
  }
  hs.sort((a, b) => Number(b.installed) - Number(a.installed));
  const pick = await vscode.window.showQuickPick(
    hs.map((h) => ({
      label: `${h.installed ? "$(check)" : "$(circle-slash)"} ${h.name}`,
      description: h.command,
      detail: h.installed ? undefined : "No está en el PATH",
      h,
    })),
    { placeHolder: "¿Qué agente quieres lanzar?" },
  );
  if (!pick) return;
  const t = vscode.window.createTerminal({
    name: pick.h.name,
    cwd: folder(),
    iconPath: new vscode.ThemeIcon("hubot"),
  });
  t.show();
  t.sendText(pick.h.command, true);
}

async function setupHooks() {
  const h = await vscode.window.showQuickPick(["claude", "codex", "opencode", "gemini", "qwen", "otro…"], {
    placeHolder: "Harness a conectar con turan",
  });
  if (!h) return;
  const id = h === "otro…" ? await vscode.window.showInputBox({ prompt: "id del harness" }) : h;
  if (!id) return;
  try {
    const text = await run(["setup", id]);
    const doc = await vscode.workspace.openTextDocument({ content: text, language: id === "claude" ? "jsonc" : "toml" });
    vscode.window.showTextDocument(doc);
  } catch (e) {
    vscode.window.showErrorMessage(`turan: ${(e as Error).message}`);
  }
}

async function newWorkspace(workspaces: WorkspacesProvider) {
  const root = folder();
  if (!root) {
    vscode.window.showWarningMessage("Abre una carpeta primero.");
    return;
  }
  const name = await vscode.window.showInputBox({
    prompt: `Nombre del workspace para ${root}`,
    value: path.basename(root).replace(/[^A-Za-z0-9._-]/g, "-"),
    validateInput: (v) => (/^[A-Za-z0-9_-][A-Za-z0-9._-]{0,63}$/.test(v) ? undefined : "Usa letras, números, - _ ."),
  });
  if (!name) return;
  try {
    await run(["ws", "new", name, "--root", root]);
    workspaces.refresh();
  } catch (e) {
    vscode.window.showErrorMessage(`turan: ${(e as Error).message}`);
  }
}

export function activate(ctx: vscode.ExtensionContext) {
  const agents = new AgentsProvider();
  const workspaces = new WorkspacesProvider();

  const status = vscode.window.createStatusBarItem(vscode.StatusBarAlignment.Left, 50);
  status.command = "turan.agents.focus";
  agents.onDidUpdate.event((list) => {
    const n = (s: Status) => list.filter((a) => a.status === s).length;
    const working = n("working");
    const waiting = n("waiting");
    status.text = `$(hubot) ${list.length}` + (working ? ` $(sync~spin) ${working}` : "") + (waiting ? ` $(bell-dot) ${waiting}` : "");
    status.tooltip = `turan: ${list.length} agentes · ${working} trabajando · ${waiting} esperan`;
    status.backgroundColor = waiting ? new vscode.ThemeColor("statusBarItem.warningBackground") : undefined;
    status.show();
  });

  ctx.subscriptions.push(
    vscode.window.registerTreeDataProvider("turan.agents", agents),
    vscode.window.registerTreeDataProvider("turan.workspaces", workspaces),
    status,
    vscode.commands.registerCommand("turan.open", () => openTuran()),
    vscode.commands.registerCommand("turan.launchAgent", launchAgent),
    vscode.commands.registerCommand("turan.setupHooks", setupHooks),
    vscode.commands.registerCommand("turan.newWorkspace", () => newWorkspace(workspaces)),
    vscode.commands.registerCommand("turan.refresh", () => {
      agents.start();
      workspaces.refresh();
    }),
    vscode.commands.registerCommand("turan.openWorkspace", async (name?: string) => {
      if (!name) {
        const list: Workspace[] = await workspaces.getChildren();
        name = await vscode.window.showQuickPick(list.map((w) => w.name), { placeHolder: "Workspace" });
      }
      if (name) openTuran(["-w", name], `turan · ${name}`);
    }),
    vscode.commands.registerCommand("turan.agentTerminal", (a: Agent) => {
      const t = vscode.window.createTerminal({ name: a.harness_name, cwd: a.cwd ?? folder() });
      t.show();
    }),
    vscode.commands.registerCommand("turan.copyPid", (a: Agent) => vscode.env.clipboard.writeText(String(a.pid))),
    vscode.window.registerTerminalProfileProvider("turan.terminal", {
      provideTerminalProfile: () =>
        new vscode.TerminalProfile({ name: "turan", shellPath: bin(), cwd: folder(), iconPath: new vscode.ThemeIcon("hubot") }),
    }),
    vscode.workspace.onDidChangeConfiguration((e) => {
      if (e.affectsConfiguration("turan")) agents.start();
    }),
    { dispose: () => agents.stop() },
  );

  agents.start();
}

export function deactivate() {}
