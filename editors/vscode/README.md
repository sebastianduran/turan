# turan para VS Code

Panel lateral con todos tus agentes de IA en ejecución (Claude Code, Codex, OpenCode, Gemini CLI, Qwen Code, OpenClaw, Hermes…), sus estados en vivo y tus workspaces de [turan](https://github.com/sebastianduran/turan).

- **Agentes**: estado (trabajando / espera input / inactivo), carpeta, CPU, RAM y último evento. Te avisa cuando uno espera tu respuesta.
- **Workspaces**: clic para abrir `turan -w <nombre>` en la terminal integrada.
- **Perfil de terminal "turan"** en el desplegable `+` de la terminal.
- **Barra de estado**: `🤖 3 ⟳ 1 🔔 1`.

Requiere el binario `turan` en el PATH (o configura `turan.path`).

## Desarrollo

```powershell
npm install
npm run compile
```

Pulsa F5 con esta carpeta abierta para lanzar un Extension Development Host. Para generar el `.vsix`: `npm run package`.
