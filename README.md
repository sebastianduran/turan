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
- **Retomar agentes de otras ventanas.** Elige un agente que corre en VS Code o en otra terminal y continúa su conversación en una pestaña de turan, bifurcándola o trayéndola entera.
- **Uso de modelos.** Tokens, coste y límites del plan por modelo, día y proyecto, leídos de los historiales locales de Claude Code, Codex, OpenCode, Gemini CLI y Qwen Code. Sin claves ni red.
- **Equipos de agentes.** Declara roles en `equipo.toml` (CEO, CTO, CMO…), cada uno con su agente, y `turan team up` los abre en pestañas. Se reparten tareas y se escriben mensajes con `turan task` y `turan send`, y turan entrega cada mensaje cuando su destinatario está libre.
- **Avisos.** Cuando un agente de otra pestaña termina o te pide permiso, la pestaña se marca y aparece un aviso.
- **Workspaces.** Guarda conjuntos de pestañas (carpeta + comando + división de paneles) y ábrelos con `turan -w nombre`.
- **Cualquier harness.** Trae 15 integrados, y añadir otro es un bloque TOML.
- **Hooks.** `turan hook` recibe eventos de Claude Code, Codex y otros para que el estado sea exacto, no estimado.
- **VS Code.** Una extensión muestra los agentes, los workspaces y el uso de modelos en la barra lateral, continúa la conversación de cualquier agente, añade el perfil de terminal "turan" y te avisa cuando un agente espera.
- **Optimizada.** Un solo binario, LTO, sin runtime y un hilo lector por panel; la interfaz solo se redibuja cuando hay cambios.

## Rendimiento

turan es una TUI: se ejecuta **dentro** de otra terminal (Windows Terminal, la de VS Code, iTerm…). Por eso la comparación honesta es doble: lo que turan consume por sí mismo y lo que suma a su terminal anfitriona.

Medido en Windows 11, Intel Core Ultra 9 275HX y 32 GB de RAM, todas con el mismo Git Bash. Tiempos: mediana de 5 ejecuciones.

| Terminal | Arranque hasta el shell | Volcar 10 MB con colores | Memoria en reposo |
|---|---:|---:|---:|
| **turan 0.1.0** (dentro de Windows Terminal) | 484 ms | **4,60 s** | **11 MB** (148 MB con WT) |
| Windows Terminal 1.25 | 382 ms | 4,16 s | 137 MB |
| Alacritty 0.17 | 263 ms | 4,82 s | 85 MB |
| WezTerm 20240203 | 252 ms | 5,02 s | 159 MB |
| conhost (consola clásica) | 102 ms | 6,20 s | 17 MB |
| Warp 2026.11 | — ¹ | — ¹ | 820 MB |

**Conclusiones:**
- **Memoria:** turan ocupa 11 MB. Incluso sumando Windows Terminal (148 MB) gasta **5,5 veces menos que Warp**, y ahí ya van incluidos el panel de agentes y la detección de procesos.
- **Rendimiento:** turan vuelca la salida más rápido que Alacritty, WezTerm y conhost, y solo un 10 % más lento que Windows Terminal sin turan. Lee el PTY en un hilo propio y redibuja como mucho una vez por fotograma, así que un agente muy verboso no lo bloquea.
- **Arranque:** turan suma unos 100 ms al arranque de su terminal anfitriona.
- **Límite de Windows:** el rendimiento de todas ronda los 2 MB/s porque en Windows lo limita ConPTY. En Linux y macOS esa barrera no existe.

¹ Warp no permite lanzar un comando al abrir desde la línea de comandos, así que solo se midió su memoria.

Método: *arranque* es el tiempo desde que se lanza el proceso hasta que el shell ejecuta su primera orden. *Volcar 10 MB* es lo que tarda `cmd /c type` en escribir 10 MB de líneas de log con colores ANSI. *Memoria* es el working set de los procesos de la terminal con un shell en reposo, sin contar el shell. Para reproducirlo:

```powershell
powershell -ExecutionPolicy Bypass -File bench\run.ps1 -Runs 5
```

## Instalación

**macOS y Linux:**

```bash
curl -fsSL https://raw.githubusercontent.com/sebastianduran/turan/main/install.sh | sh
```

En macOS instala un binario universal (Apple Silicon e Intel, macOS 11 o posterior) en `~/.local/bin`. También hay binarios por arquitectura en [Releases](https://github.com/sebastianduran/turan/releases).

**Windows:** descarga el `.zip` de [Releases](https://github.com/sebastianduran/turan/releases).

**Desde el código** (cualquier sistema):

```bash
cargo install --path crates/turan
```

Shell por defecto: en macOS y Linux, tu `$SHELL` como shell de login (zsh en macOS); en Windows, Git Bash si está instalado (para tener bash completo) y si no, PowerShell. Puedes cambiarlo en la configuración.

**macOS:**
- Option no envía Alt por defecto. Para atajos con Alt dentro de los agentes, actívalo en tu terminal: en Terminal.app, *Ajustes → Perfiles → Teclado → Usar Opción como tecla Meta*; en iTerm2, *Profiles → Keys → Left Option key: Esc+*.
- Los atajos con ⌘ los captura la terminal anfitriona; turan usa el prefijo `Ctrl+A`.

## Uso

```bash
turan                      # abre la TUI (usa el workspace de la carpeta actual si existe)
turan -w api               # abre el workspace "api"
turan agents               # lista los agentes en ejecución
turan agents --json --watch 2000   # flujo JSON (lo usa la extensión de VS Code)
turan harnesses            # harnesses soportados y cuáles tienes instalados
turan usage                # uso de modelos de los últimos 30 días (-d 1 = hoy, --json)
turan sessions             # historial de conversaciones de los agentes (filtra: turan sessions api)
turan resume 3b5d2963      # entra en una sesión, en su carpeta (--fork para bifurcarla)
turan team init           # crea un equipo.toml de ejemplo
turan team up             # abre el equipo: una pestaña por rol
turan team status         # qué hace cada rol, tareas y mensajes
turan send cto "revisa el login"   # mensaje a un rol (o a `usuario`)
turan task add "Montar la API" --to cto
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
| `g` / `Tab` | enfocar el panel de agentes (↑↓; Enter salta a su pestaña o, si es externo, lo retoma) |
| `s` | sesiones de los agentes: escribe para filtrar, Enter para retomar o bifurcar |
| `e` | equipo: roles, tareas abiertas y mensajes para ti |
| `u` | uso de modelos (1-3 cambia el periodo, r recarga) |
| `b` | mostrar/ocultar la barra de agentes |
| `w`, `W`, `S` | cambiar · crear · guardar workspace |
| `r` | renombrar pestaña |
| `:` | paleta de comandos |
| `[` o `Shift+RePág` | historial |
| `Ctrl+A Ctrl+A` | envía `Ctrl+A` al programa |
| `q` | salir |

## Retomar un agente que corre fuera de turan

Un agente abierto en otra ventana (VS Code, otra terminal, la app de escritorio) aparece en el panel como *externo*. Su terminal pertenece a otro programa, así que turan no puede meterse en ella, pero sí continuar su conversación. Selecciónalo con `Ctrl+A g` y pulsa `Enter`:

| Opción | Qué hace |
|---|---|
| **Bifurcar la conversación aquí** | Abre una copia de la conversación en una pestaña nueva; el original sigue intacto (`claude --continue --fork-session`, `codex fork --last`, `qwen --continue --fork-session`). |
| **Traer la conversación aquí** | Cierra el proceso original (pidiéndole que salga para que guarde la sesión) y la retoma en turan (`claude --continue`, `codex resume --last`, `opencode --continue`, `gemini --resume latest`, `qwen --continue`). |
| **Nueva sesión** | El mismo harness, desde cero, en la carpeta del agente. |
| **Shell en su carpeta** | Solo una pestaña en esa carpeta. |

Cada harness define estos comandos con `resume` y `fork` en `config.toml`, y puedes cambiarlos.

## Sesiones: entrar en cualquier conversación

`Ctrl+A s` lista las conversaciones de los agentes de los últimos 30 días, de la más reciente a la más antigua, con su título, agente, proyecto, última actividad y tokens. Escribe para filtrar (`api`, `codex`, una palabra del título) y pulsa `Enter`:

| Opción | Qué hace |
|---|---|
| **Ir a su pestaña** | Si ya corre en turan, salta a ella. |
| **Retomar la conversación** | La abre en una pestaña nueva, en su carpeta, con su agente (`claude --resume <id>`, `codex resume <id>`, `opencode --session <id>`, `qwen --resume <id>`). |
| **Bifurcar** | Copia la conversación en una nueva y deja la original intacta (Claude, Codex, Qwen). |
| **Nueva sesión** / **Shell en su carpeta** | Empieza de cero en esa carpeta. |

Lo mismo desde la línea de comandos:

```
$ turan sessions api
ID        AGENTE   ACTIVIDAD   PROYECTO                  TOKENS  TÍTULO
5f2c8a10  claude   hace 2 h    code\api                 18,2 M  Migrar la autenticación a OAuth
019b7e44  codex    hace 3 d    code\api-docs             4,1 M  Corrige los ejemplos de la API

$ turan resume 5f2c8a10          # basta el principio del id; --fork para bifurcar, --print para ver el comando
```

El título es el que puso el agente o el usuario (Claude, Codex, OpenCode) o, si no hay, el primer mensaje. Gemini CLI solo retoma por número de lista y guarda un hash en lugar de la carpeta, así que sus sesiones aparecen pero no se pueden retomar una a una; en su carpeta, `gemini --resume latest` abre la última. Los comandos son `resume_id` y `fork_id` en `config.toml` (`{id}` se sustituye por el id).

## Uso de modelos

`Ctrl+A u` abre el panel de uso, y `turan usage` lo muestra en la terminal (cifras de ejemplo):

```
Uso de modelos · últimos 30 días · 1,9 B tokens en 41 230 peticiones y 512 sesiones

HARNESS    MODELO                       PETIC.   ENTRADA    SALIDA  CACHÉ LEE  CACHÉ ESC     TOTAL     COSTE
claude     claude-opus-…                 9 812     1,1 M     3,9 M      1,2 B     40,1 M     1,3 B         —
codex      gpt-…                        24 101     310 M     4,2 M      280 M          0     594 M         —
…
Límites del plan
  codex    semanal   12,0 % · se reinicia en 3 d 6 h · plan pro
```

Lee lo que cada harness ya guarda en tu disco, sin claves ni red:

| Harness | De dónde sale |
|---|---|
| Claude Code | `~/.claude/projects/**/*.jsonl` |
| Codex | `~/.codex/sessions/**/rollout-*.jsonl` (también el % usado de los límites del plan) |
| OpenCode | `~/.local/share/opencode/opencode.db` |
| Gemini CLI | `~/.gemini/tmp/*/chats/*.json` |
| Qwen Code | `~/.qwen/projects/*/chats/*.jsonl` |

La lectura es incremental: la primera vez recorre los historiales y después solo lee lo nuevo.

**Coste.** Se muestra cuando el harness lo registra (OpenCode) o cuando defines el precio del modelo, en USD por millón de tokens. Con una suscripción (Claude Pro/Max, ChatGPT Plus/Pro) no pagas por token, así que el coste es una referencia:

```toml
[prices."claude-opus-4-1"]   # nombre exacto o prefijo del modelo
input = 15.0
output = 75.0
cache_read = 1.5
cache_write = 18.75
```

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

## Equipos de agentes

Varios agentes trabajan en el mismo proyecto, cada uno con un rol, como en una empresa: el CEO
reparte el trabajo y los demás lo hacen y le informan. Cada rol puede usar un agente distinto.

```bash
cd mi-proyecto
turan team init      # crea equipo.toml con un ejemplo (CEO, CTO, CMO)
turan team up        # abre una pestaña por rol y le da a cada agente sus instrucciones
```

```toml
# equipo.toml
goal = "Lanzar la web de reservas del restaurante."

[[role]]
id = "ceo"
agent = "claude"
prompt = "Diriges el equipo: conviertes el objetivo en tareas, las repartes y revisas."

[[role]]
id = "cto"
agent = "codex"            # id de un harness o un comando completo
reports_to = "ceo"
worktree = true            # su propia rama (equipo/cto) en .turan/worktrees/cto
prompt = "Arquitectura, código y pruebas."

[[role]]
id = "cmo"
agent = "gemini"
reports_to = "ceo"
cwd = "marketing"
prompt = "Textos de la web y plan de lanzamiento."
```

Cómo se coordinan:

- **Instrucciones.** Al abrir el equipo, turan escribe a cada agente su rol, quién es quién y
  cómo usar los comandos del equipo (`.turan/roles/<id>.md`). El rol sin `reports_to` recibe el
  objetivo y empieza a repartir tareas.
- **Mensajes.** `turan send <rol> "texto"` deja el mensaje en el buzón, y turan lo escribe en la
  pestaña del destinatario como `[de ceo] texto` cuando ese agente está libre. Nunca lo escribe
  mientras trabaja, mientras muestra un diálogo de permisos ni mientras tú tecleas en su pestaña.
  Los mensajes a `usuario` te llegan como aviso y en la vista de equipo (`Ctrl+A e`).
- **Tareas.** `turan task add "título" --to <rol>` crea la tarea y avisa al rol asignado.
  `task start`, `task done --note` y `task block --note` actualizan el tablero y avisan a quien
  la creó. `turan task list` muestra el tablero.
- **Esperas.** `turan wait <rol>` vuelve cuando ese rol ha recibido sus mensajes y ha terminado
  su turno, para scripts o para un agente que no pueda avanzar sin otro.
- **Sin pisarse.** Con `worktree = true`, el rol trabaja en su propio worktree y rama de git.

Todo lo compartido vive en `.turan/` (buzón, `tasks.json`, `state.json`), con un `.gitignore`
propio para que no acabe en el repositorio. Funciona con cualquier agente porque turan escribe
en su terminal como lo harías tú. Cada agente sigue pidiendo sus permisos de siempre, así que
permite los comandos `turan` en el agente para que trabaje sin pararse (en Claude Code:
`--allowedTools "Bash(turan:*)"`).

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
npm install && npm run package   # genera turan-0.3.0.vsix
code --install-extension turan-0.3.0.vsix
```

## Arquitectura

```
crates/
  turan-core/   config, harnesses, workspaces, equipos, detección de agentes, eventos (sin UI)
  turan/        binario: TUI (ratatui), PTY (portable-pty) + vt100, CLI (clap)
editors/
  vscode/       extensión: árbol de agentes y workspaces, perfil de terminal
```

- **PTY**: `portable-pty` (ConPTY / openpty) y un hilo lector por panel que alimenta un parser `vt100`.
- **Detección**: `sysinfo` recorre los procesos, los compara con el registro de harnesses, agrupa los subprocesos y atribuye cada agente al panel cuyo shell es su antecesor o, si la cadena de padres se rompe (Git Bash en Windows), por la variable `TURAN_PANE` que hereda de su panel.
- **Estado**: salida reciente del panel → *trabajando*; texto de confirmación en pantalla o hook `Notification` → *espera input*; si no, *inactivo*.

## Firma de código

Los binarios de Windows de las releases van firmados con Authenticode, así que Smart App Control y SmartScreen no los bloquean. Los de macOS se firman con un certificado Developer ID y se notarizan con Apple, para que Gatekeeper no los bloquee aunque se descarguen desde el navegador.

**Code signing policy:** Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

- **Committers and reviewers:** [miembros del repositorio](https://github.com/sebastianduran/turan/graphs/contributors)
- **Approvers:** [@sebastianduran](https://github.com/sebastianduran)

Solo se firman binarios compilados por GitHub Actions a partir de este repositorio (`.github/workflows/release.yml`), y cada firma la aprueba a mano un *approver*.

**Privacy policy:** This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it. turan no hace conexiones de red: todo (detección de agentes, eventos, workspaces, estadísticas de uso) es local.

## Licencia

MIT
