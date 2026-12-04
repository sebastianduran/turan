#!/usr/bin/env bash
# Genera ~10 MB de texto parecido a la salida de un agente/compilador:
# líneas de log con colores ANSI, rutas y texto. Uso: gen.sh <salida>
out=${1:-bench.txt}
awk 'BEGIN {
  srand(42);
  split("INFO WARN ERROR DEBUG", lvl, " ");
  split("32 33 31 36", col, " ");
  size = 0; i = 0;
  while (size < 10 * 1024 * 1024) {
    k = int(rand() * 4) + 1;
    line = sprintf("\033[2m%06d\033[0m \033[%sm%-5s\033[0m crates/turan/src/app.rs:%d \033[1mprocesando\033[0m tarea %d · el agente escribió %d tokens en %.2fs ✓",
      i, col[k], lvl[k], int(rand() * 900), i, int(rand() * 5000), rand() * 9);
    print line;
    size += length(line) + 1; i++;
  }
}' > "$out"
