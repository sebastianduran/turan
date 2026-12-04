<div align="center">

# turan

**La terminal para tus agentes de IA.** Ligera, escrita en Rust y pensada para correr muchos agentes a la vez.

Claude Code · Codex · OpenCode · Gemini CLI · Antigravity · Qwen Code · OpenClaw · Hermes · herdr · Copilot CLI · Cursor Agent · Aider · Amp · Goose · Crush · *y el que quieras añadir*

</div>

```
 turan  mi-proyecto   1:api ⠹  2:web ◆  3:shell
┌──────────────────────────────────────────┬┃ Agentes 3 · 1 activos ─────────┐
│ $ claude                                 │┃ ⠹ Claude Code       trabajando │
│ ╭──────────────────────────────╮         │┃    #1 api · 4m · 12% · 310MB   │
│ │ ✻ Welcome to Claude Code     │         │┃ ◆ OpenAI Codex    espera input │
│ ╰──────────────────────────────╯         │┃    #2 web · 9m · 0% · 120MB    │
│ > refactoriza el módulo de auth…         │┃ ● OpenCode            inactivo │
│                                          │┃    externo · docs · 1h02m      │
└──────────────────────────────────────────┴┃ Instalados: claude codex …     ┘
 Ctrl+A ? ayuda     Codex en #2 web pide input         1 trabajando  1 esperan
```

## Qué hace

- **Shell real, compatibilidad total.** Cada panel ejecuta tu shell (bash, zsh, fish, Git Bash, PowerShell) dentro de un PTY real (ConPTY en Windows), así que funcionan *todos* los comandos de bash, los TUIs (vim, htop) y los propios agentes.
- **Panel de agentes en vivo.** Detecta cualquier agente que esté corriendo en tu máquina, dentro o fuera de turan, y muestra su estado: *trabajando*, *espera input* o *inactivo*, junto con CPU, RAM, tiempo y pestaña.
- **Avisos.** Cuando un agente de otra pestaña termina o te pide permiso, la pestaña se marca y aparece un aviso.
- **Workspaces.** Guarda conjuntos de pestañas (carpeta + comando + división de paneles) y ábrelos con `turan -w nombre`.
- **Cualquier harness.** Trae 15 integrados, y añadir otro es un bloque TOML.
- **Hooks.** `turan hook` recibe eventos de Claude Code, Codex y otros para que el estado sea exacto, no estimado.
- **VS Code.** Una extensión muestra los agentes y workspaces en la barra lateral, añade el perfil de terminal "turan" y te avisa cuando un agente espera.
- **Optimizada.** Un solo binario, LTO, sin runtime y un hilo lector por panel; la interfaz solo se redibuja cuando hay cambios.

## Instalación

```bash
# desde el código
cargo install --path crates/turan

# o descarga el binario de Releases
```

En Windows, turan usa Git Bash si está instalado (para tener bash completo); si no, PowerShell. Puedes cambiarlo en la configuración.

## Uso

```bash
turan                      # abre la TUI (usa el workspace de la carpeta actual si existe)
turan -w api               # abre el workspace "api"
turan agents               # lista los agentes en ejecución
turan agents --json --watch 2000   # flujo JSON (lo usa la extensión de VS Code)
turan harnesses            # harnesses soportados y cuáles tienes instalados
turan ws new api --root ~/code/api
turan ws add-tab api agente --cmd claude --split ""
turan ws list
turan init                 # crea config.toml y muestra las rutas
```

### Atajos (prefijo `Ctrl+A`, configurable)

| Tecla | Acción |
|---|---|
| `c` | nueva pestaña |
| `a` | lanzar agente (selector con filtro) |
| `1`–`9`, `n`, `p` | ir a pestaña / siguiente / anterior |
| `v`, `o`, `x` | dividir · cambiar de panel · cerrar panel |
| `g` / `Tab` | enfocar el panel de agentes (↑↓, Enter salta a la pestaña del agente) |
| `s` | mostrar/ocultar agentes |
| `w`, `W`, `S` | cambiar · crear · guardar workspace |
| `r` | renombrar pestaña |
| `:` | paleta de comandos |
| `[` o `Shift+RePág` | historial |
| `Ctrl+A Ctrl+A` | envía `Ctrl+A` al programa |
| `q` | salir |

## Conectar los harnesses

turan detecta los agentes por proceso sin configurar nada. Con hooks el estado es exacto:

```bash
turan setup claude   # imprime el bloque de hooks para ~/.claude/settings.json
turan setup codex    # imprime la línea notify para ~/.codex/config.toml
turan setup <otro>   # instrucciones genéricas: `turan hook <id> <evento>`
```

## Añadir un harness

En `config.toml` (`turan init` te dice dónde está):

```toml
[[harnesses]]
id = "mi-agente"
name = "Mi agente"
command = "mi-agente --interactive"
bins = ["mi-agente"]                 # nombre del ejecutable
packages = ["@mi-org/mi-agente"]     # si corre bajo node/python
waiting_patterns = ["continue?"]     # texto que indica que espera input
```

Un `id` existente sustituye al integrado; así puedes, por ejemplo, cambiar el comando de `claude`.

## Workspaces

```toml
# ~/.config/turan/workspaces/api.toml
name = "api"
root = "/home/yo/code/api"

[[tabs]]
name = "agente"
command = "claude"
split = ""            # segundo panel con shell

[[tabs]]
name = "tests"
cwd = "backend"
command = "cargo watch -x test"

[env]
RUST_LOG = "debug"
```

## VS Code

```bash
cd editors/vscode
npm install && npm run package   # genera turan-0.1.0.vsix
code --install-extension turan-0.1.0.vsix
```

## Arquitectura

```
crates/
  turan-core/   config, harnesses, workspaces, detección de agentes, eventos (sin UI)
  turan/        binario: TUI (ratatui), PTY (portable-pty) + vt100, CLI (clap)
editors/
  vscode/       extensión: árbol de agentes y workspaces, perfil de terminal
```

- **PTY**: `portable-pty` (ConPTY / openpty) y un hilo lector por panel que alimenta un parser `vt100`.
- **Detección**: `sysinfo` recorre los procesos, los compara con el registro de harnesses, agrupa los subprocesos y atribuye cada agente al panel cuyo shell es su antecesor.
- **Estado**: salida reciente del panel → *trabajando*; texto de confirmación en pantalla o hook `Notification` → *espera input*; si no, *inactivo*.

## Licencia

MIT
