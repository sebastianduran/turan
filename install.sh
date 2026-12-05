#!/bin/sh
# Instala turan desde la última release de GitHub (macOS y Linux).
#
#   curl -fsSL https://raw.githubusercontent.com/sebastianduran/turan/main/install.sh | sh
#
# Variables opcionales:
#   TURAN_VERSION=v0.3.0   versión concreta (por defecto, la última)
#   TURAN_INSTALL_DIR=...  carpeta destino (por defecto ~/.local/bin)
set -eu

repo="sebastianduran/turan"
dir="${TURAN_INSTALL_DIR:-$HOME/.local/bin}"

case "$(uname -s)" in
  Darwin) target="universal-apple-darwin" ;; # un solo binario para Apple Silicon e Intel
  Linux)
    case "$(uname -m)" in
      x86_64 | amd64) target="x86_64-unknown-linux-gnu" ;;
      *) echo "turan: no hay binario para Linux $(uname -m); instálalo con: cargo install --git https://github.com/$repo turan" >&2; exit 1 ;;
    esac ;;
  *) echo "turan: sistema no soportado: $(uname -s) (en Windows descarga el .zip de Releases)" >&2; exit 1 ;;
esac

version="${TURAN_VERSION:-}"
if [ -z "$version" ]; then
  # Sigue la redirección de /releases/latest (…/tag/vX.Y.Z): no gasta el límite de la API.
  version=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$repo/releases/latest" |
    sed -n 's|.*/tag/||p')
  [ -n "$version" ] || { echo "turan: no se pudo obtener la última versión" >&2; exit 1; }
fi

asset="turan-$version-$target.tar.gz"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

echo "Descargando ${asset}..."
curl -fsSL "https://github.com/$repo/releases/download/$version/$asset" -o "$tmp/$asset"
tar xzf "$tmp/$asset" -C "$tmp"

mkdir -p "$dir"
install -m 755 "$tmp/turan" "$dir/turan"

echo "turan $version instalado en $dir/turan"
case ":$PATH:" in
  *":$dir:"*) ;;
  *) echo "Añade $dir a tu PATH, por ejemplo: echo 'export PATH=\"$dir:\$PATH\"' >> ~/.zshrc" ;;
esac
