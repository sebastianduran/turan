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
  resume?: string | null;
  fork?: string | null;
  resume_id?: string | null;
  fork_id?: string | null;
  installed: boolean;
}

interface Session {
  harness: string;
  id: string;
  title: string;
  cwd: string | null;
  project: string;
  started: number;
  updated: number;
  model: string;
  tokens: Tokens;
  requests: number;
  first_prompt: string | null;
  last_prompt: string | null;
}

interface Tokens {
  input: number;
  output: number;
  cache_read: number;
  cache_write: number;
  reasoning: number;
}

interface Totals {
  tokens: Tokens;
  requests: number;
  sessions: number;
  cost: number;
  unpriced_tokens: number;
}

interface Limit {
  harness: string;
  name: string;
  used_percent: number;
  window_minutes: number | null;
  resets_at: number | null;
  plan: string | null;
}

interface Summary {
  total: Totals;
  harnesses: ({ harness: string } & Totals)[];
  models: ({ harness: string; model: string } & Totals)[];
  days: ({ date: string } & Totals)[];
  projects: ({ project: string; harnesses: string[] } & Totals)[];
  limits: Limit[];
  errors: string[];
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

// ───────────────────────────── Uso ─────────────────────────────

const total = (t: Tokens) => t.input + t.output + t.cache_read + t.cache_write;

function fmtTokens(n: number): string {
  if (n < 1000) return String(n);
  const [v, u] = n < 1e6 ? [n / 1e3, "k"] : n < 1e9 ? [n / 1e6, "M"] : [n / 1e9, "B"];
  return `${v >= 100 ? v.toFixed(0) : v.toFixed(1)} ${u}`;
}

function fmtCost(t: Totals): string {
  if (t.cost <= 0) return "";
  return `${t.unpriced_tokens > 0 ? "≥" : ""}$${t.cost.toFixed(2)}`;
}

function windowLabel(l: Limit): string {
  if (l.window_minutes === 10080) return "semanal";
  if (l.window_minutes === 1440) return "diario";
  if (l.window_minutes && l.window_minutes % 60 === 0) return `${l.window_minutes / 60} h`;
  return l.window_minutes ? `${l.window_minutes} min` : l.name;
}

type UsageNode = { label: string; description?: string; tooltip?: string; icon?: string; children?: UsageNode[] };

const PERIODS: [string, number][] = [
  ["hoy", 1],
  ["7 días", 7],
  ["30 días", 30],
];

class UsageProvider implements vscode.TreeDataProvider<UsageNode> {
  private readonly emitter = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.emitter.event;
  private period = 1;
  private nodes: UsageNode[] = [];
  private timer?: NodeJS.Timeout;
  private loading = false;

  start() {
    this.refresh();
    clearInterval(this.timer);
    this.timer = setInterval(() => this.refresh(), 5 * 60 * 1000);
  }

  stop() {
    clearInterval(this.timer);
  }

  async choosePeriod() {
    const pick = await vscode.window.showQuickPick(
      PERIODS.map(([l], i) => ({ label: l, i })),
      { placeHolder: "Periodo de las estadísticas" },
    );
    if (pick) {
      this.period = pick.i;
      this.refresh();
    }
  }

  async refresh() {
    if (this.loading) return;
    this.loading = true;
    const [label, days] = PERIODS[this.period];
    try {
      const s: Summary = JSON.parse(await run(["usage", "--json", "--days", String(days)]));
      this.nodes = this.build(s, label);
    } catch (e) {
      this.nodes = [{ label: "No se pudieron leer las estadísticas", description: (e as Error).message, icon: "warning" }];
    }
    this.loading = false;
    this.emitter.fire();
  }

  private build(s: Summary, label: string): UsageNode[] {
    const t = s.total;
    const out: UsageNode[] = [
      {
        label: `${fmtTokens(total(t.tokens))} tokens`,
        description: `${label} · ${t.requests} peticiones · ${t.sessions} sesiones ${fmtCost(t)}`,
        icon: "graph",
        children: s.harnesses.map((h) => ({
          label: h.harness,
          description: `${fmtTokens(total(h.tokens))} · ${h.requests} petic. ${fmtCost(h)}`,
          icon: "hubot",
        })),
      },
    ];
    if (s.limits.length) {
      out.push({
        label: "Límites del plan",
        icon: "dashboard",
        children: s.limits.map((l) => {
          const now = Date.now() / 1000;
          // Si la ventana ya se reinició desde la última observación, el porcentaje no vale.
          const stale = l.resets_at !== null && l.resets_at <= now;
          const pct = stale ? 0 : l.used_percent;
          const mins = l.resets_at ? Math.max(0, l.resets_at - now) / 60 : 0;
          const reset = stale
            ? ` · ya se reinició (${l.used_percent.toFixed(0)} % en la última sesión)`
            : l.resets_at
              ? ` · se reinicia en ${mins >= 1440 ? `${Math.floor(mins / 1440)} d` : `${Math.floor(mins / 60)} h ${Math.floor(mins % 60)} min`}`
              : "";
          return {
            label: `${l.harness} ${windowLabel(l)}`,
            description: `${pct.toFixed(0)} %${reset}`,
            icon: pct >= 90 ? "error" : pct >= 70 ? "warning" : "pass",
          };
        }),
      });
    }
    out.push({
      label: "Modelos",
      icon: "symbol-class",
      children: s.models.map((m) => ({
        label: m.model,
        description: `${m.harness} · ${fmtTokens(total(m.tokens))} · ${m.requests} petic. ${fmtCost(m)}`,
        tooltip:
          `entrada ${fmtTokens(m.tokens.input)} · salida ${fmtTokens(m.tokens.output)}` +
          ` · caché leída ${fmtTokens(m.tokens.cache_read)} · caché escrita ${fmtTokens(m.tokens.cache_write)}`,
        icon: "symbol-method",
      })),
    });
    if (s.days.length > 1) {
      const max = Math.max(1, ...s.days.map((d) => total(d.tokens)));
      out.push({
        label: "Por día",
        icon: "calendar",
        children: [...s.days].reverse().map((d) => {
          const v = total(d.tokens);
          return {
            label: d.date,
            description: `${"█".repeat(Math.round((v / max) * 20))} ${fmtTokens(v)}`,
          };
        }),
      });
    }
    out.push({
      label: "Proyectos",
      icon: "folder",
      children: s.projects.slice(0, 20).map((p) => ({
        label: p.project,
        description: `${fmtTokens(total(p.tokens))} · ${p.harnesses.join(", ")}`,
        icon: "folder-opened",
      })),
    });
    for (const e of s.errors) out.push({ label: "Aviso", description: e, icon: "warning" });
    return out;
  }

  getTreeItem(n: UsageNode): vscode.TreeItem {
    const item = new vscode.TreeItem(
      n.label,
      n.children?.length
        ? n.icon === "graph" || n.icon === "dashboard"
          ? vscode.TreeItemCollapsibleState.Expanded
          : vscode.TreeItemCollapsibleState.Collapsed
        : vscode.TreeItemCollapsibleState.None,
    );
    item.description = n.description;
    item.tooltip = n.tooltip;
    if (n.icon) item.iconPath = new vscode.ThemeIcon(n.icon);
    return item;
  }

  getChildren(n?: UsageNode): UsageNode[] {
    if (n) return n.children ?? [];
    return this.loading && !this.nodes.length ? [{ label: "Leyendo historiales…", icon: "loading~spin" }] : this.nodes;
  }
}

// ───────────────────────────── Sesiones ────────────────────────────

function ago(ts: number): string {
  const m = Math.max(0, Math.floor((Date.now() / 1000 - ts) / 60));
  if (m < 1) return "ahora";
  if (m < 60) return `hace ${m} min`;
  if (m < 1440) return `hace ${Math.floor(m / 60)} h`;
  if (m < 2880) return "ayer";
  return `hace ${Math.floor(m / 1440)} d`;
}

const SESSION_ICON: Record<string, string> = { claude: "sparkle", codex: "terminal", opencode: "code", gemini: "star-empty", qwen: "symbol-misc" };

/** Historial de conversaciones de los agentes (`turan sessions --json`). */
class SessionsProvider implements vscode.TreeDataProvider<Session> {
  private readonly emitter = new vscode.EventEmitter<void>();
  readonly onDidChangeTreeData = this.emitter.event;
  private sessions: Session[] = [];
  private loading = false;
  private loaded = false;
  filter = "";

  refresh() {
    if (this.loading) return;
    this.loading = true;
    this.emitter.fire();
    run(["sessions", "--json", "-n", "500"])
      .then((out) => {
        this.sessions = JSON.parse(out);
        this.loaded = true;
      })
      .catch((e) => vscode.window.showErrorMessage(`turan: ${(e as Error).message}`))
      .finally(() => {
        this.loading = false;
        this.emitter.fire();
      });
  }

  /** Carga la lista la primera vez que se muestra la vista. */
  ensureLoaded() {
    if (!this.loaded) this.refresh();
  }

  async chooseFilter() {
    const v = await vscode.window.showInputBox({
      prompt: "Filtrar sesiones por título, proyecto, agente o modelo (vacío = todas)",
      value: this.filter,
    });
    if (v === undefined) return;
    this.filter = v.trim();
    this.emitter.fire();
  }

  getTreeItem(s: Session): vscode.TreeItem {
    const item = new vscode.TreeItem(s.title);
    item.iconPath = new vscode.ThemeIcon(SESSION_ICON[s.harness] ?? "comment-discussion");
    item.description = `${s.harness} · ${s.project} · ${ago(s.updated)}`;
    const md = new vscode.MarkdownString();
    md.appendMarkdown(`**${s.title}**\n\n`);
    md.appendMarkdown(`${s.harness} · ${s.model} · ${fmtTokens(s.tokens.input + s.tokens.output + s.tokens.cache_read + s.tokens.cache_write)} tokens · ${s.requests} peticiones\n\n`);
    md.appendMarkdown(`${s.cwd ?? "carpeta desconocida"}\n\n`);
    if (s.first_prompt) md.appendMarkdown(`*Primer mensaje:* ${s.first_prompt}\n\n`);
    if (s.last_prompt && s.last_prompt !== s.first_prompt) md.appendMarkdown(`*Último:* ${s.last_prompt}\n\n`);
    md.appendMarkdown(`\`${s.id}\``);
    item.tooltip = md;
    item.contextValue = "session";
    item.command = { command: "turan.openSession", title: "Abrir", arguments: [s] };
    return item;
  }

  getChildren(): Session[] {
    const words = this.filter.toLowerCase().split(/\s+/).filter(Boolean);
    return this.sessions.filter((s) => {
      const hay = [s.harness, s.title, s.project, s.cwd, s.model, s.id, s.first_prompt, s.last_prompt].join(" ").toLowerCase();
      return words.every((w) => hay.includes(w));
    });
  }
}

/** Retoma o bifurca una sesión en una terminal nueva (`turan resume`, que entra en su carpeta). */
async function openSession(s: Session) {
  let hs: HarnessInfo[] = [];
  try {
    hs = JSON.parse(await run(["harnesses", "--json"]));
  } catch (e) {
    vscode.window.showErrorMessage(`turan: ${(e as Error).message}`);
    return;
  }
  const h = hs.find((x) => x.id === s.harness);
  type Opt = vscode.QuickPickItem & { args?: string[] };
  const key = `${s.harness}:${s.id}`;
  const options: Opt[] = [];
  if (h?.resume_id) options.push({ label: "$(debug-continue) Retomar la conversación", description: h.resume_id.replace("{id}", s.id), args: ["resume", key] });
  if (h?.fork_id) options.push({ label: "$(repo-forked) Bifurcar (copia nueva, la original no cambia)", description: h.fork_id.replace("{id}", s.id), args: ["resume", key, "--fork"] });
  if (!h?.resume_id) options.push({ label: "$(info) Este agente no permite retomar una sesión concreta", description: h?.resume ? `en su carpeta, ${h.resume} abre la última` : "" });
  options.push({ label: "$(terminal) Terminal en su carpeta", description: s.cwd ?? "carpeta desconocida" });
  const pick = await vscode.window.showQuickPick(options, { placeHolder: `${s.harness} · ${s.title}` });
  if (!pick || pick.label.startsWith("$(info)")) return;
  const cwd = s.cwd ?? folder();
  const t = pick.args
    ? vscode.window.createTerminal({ name: s.title.slice(0, 40), shellPath: bin(), shellArgs: pick.args, cwd, iconPath: new vscode.ThemeIcon("hubot") })
    : vscode.window.createTerminal({ name: s.project, cwd });
  t.show();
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

/** Continúa en VS Code la conversación de un agente que corre en otro sitio. */
async function resumeAgent(a: Agent) {
  let hs: HarnessInfo[] = [];
  try {
    hs = JSON.parse(await run(["harnesses", "--json"]));
  } catch (e) {
    vscode.window.showErrorMessage(`turan: ${(e as Error).message}`);
    return;
  }
  const h = hs.find((x) => x.id === a.harness);
  if (!h) return;
  const options: { label: string; description: string; command: string }[] = [];
  if (h.fork) options.push({ label: "Bifurcar la conversación", description: `${h.fork} · el original sigue abierto`, command: h.fork });
  if (h.resume) options.push({ label: "Retomar la conversación", description: h.resume, command: h.resume });
  options.push({ label: `Nueva sesión de ${h.name}`, description: h.command, command: h.command });
  const pick = await vscode.window.showQuickPick(options, { placeHolder: `${h.name} · ${a.cwd ?? ""}` });
  if (!pick) return;
  const t = vscode.window.createTerminal({ name: h.name, cwd: a.cwd ?? folder(), iconPath: new vscode.ThemeIcon("hubot") });
  t.show();
  t.sendText(pick.command, true);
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
  const usage = new UsageProvider();
  const sessions = new SessionsProvider();
  const sessionsView = vscode.window.createTreeView("turan.sessions", { treeDataProvider: sessions });
  if (sessionsView.visible) sessions.ensureLoaded();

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
    vscode.window.registerTreeDataProvider("turan.usage", usage),
    vscode.commands.registerCommand("turan.usageRefresh", () => usage.refresh()),
    vscode.commands.registerCommand("turan.usagePeriod", () => usage.choosePeriod()),
    vscode.commands.registerCommand("turan.resumeAgent", (a: Agent) => resumeAgent(a)),
    sessionsView,
    sessionsView.onDidChangeVisibility((e) => e.visible && sessions.ensureLoaded()),
    vscode.commands.registerCommand("turan.sessionsRefresh", () => sessions.refresh()),
    vscode.commands.registerCommand("turan.sessionsFilter", async () => {
      await sessions.chooseFilter();
      sessionsView.description = sessions.filter ? `«${sessions.filter}»` : undefined;
    }),
    vscode.commands.registerCommand("turan.openSession", (s: Session) => openSession(s)),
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
    { dispose: () => usage.stop() },
  );

  agents.start();
  usage.start();
}

export function deactivate() {}
