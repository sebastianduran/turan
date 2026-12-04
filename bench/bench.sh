#!/usr/bin/env bash
# Ejecutado DENTRO de cada terminal. Uso: bench.sh <nombre> <dir_salida> <archivo> [cat|type]
# Escribe:
#   <nombre>.ready  milisegundos epoch en que el shell empezó a ejecutar (tiempo de arranque)
#   <nombre>.ms     milisegundos que tardó en volcarse <archivo> a la terminal
# "type" usa cmd.exe (escritor nativo de Windows); "cat" el de Git Bash, que pasa
# por la capa MSYS y en Windows es mucho más lento que cualquier terminal.
name=$1
out=$2
file=$3
writer=${4:-type}
date +%s%3N > "$out/$name.ready"
s=$(date +%s%N)
if [ "$writer" = cat ]; then
  cat "$file"
else
  cmd.exe //c type "$(cygpath -w "$file")"
fi
e=$(date +%s%N)
echo $(((e - s) / 1000000)) > "$out/$name.ms"
