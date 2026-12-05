#!/usr/bin/env bash
# Abbild für linux/amd64 und linux/arm64 lokal bauen und in den lokalen Docker laden – ohne Push.
#   scripts/image-lokal.sh bauen        Plattformen nacheinander bauen, dann ein Multi-Arch-Abbild
#                                       (ein Manifest) als git-preview:abnahme laden
#   scripts/image-lokal.sh aufraeumen   nur die eigenen Reste entfernen: Abbilder git-preview:abnahme*
#                                       und den eigenen Builder git-preview-bau samt Build-Cache
# Gebaut wird mit einem eigenen Builder (docker-container), damit sich sein Cache ohne prune entfernen
# lässt. Die Plattformen laufen nacheinander, weil kleine Docker-VMs sonst überlastet sind; der
# abschließende Multi-Arch-Lauf kommt dann vollständig aus dem Cache. Voraussetzung: Docker mit
# containerd-Abbildspeicher (Multi-Arch-Abbilder lokal) und Emulation für die fremde Architektur.
set -euo pipefail
cd "$(dirname "$0")/.."

ABBILD=${ABBILD:-git-preview:abnahme}
PLATTFORMEN=${PLATTFORMEN:-linux/amd64 linux/arm64}
BUILDER=${BUILDER:-git-preview-bau}

log() { printf '[%s] %s\n' "$(date -u +%H:%M:%S)" "$*"; }

case "${1:-}" in
  bauen)
    if [[ "$(docker info --format '{{json .DriverStatus}}')" != *io.containerd.snapshotter* ]]; then
      echo "Docker ohne containerd-Abbildspeicher: Multi-Arch-Abbilder lassen sich nicht lokal laden" >&2
      exit 1
    fi
    docker buildx inspect "$BUILDER" >/dev/null 2>&1 ||
      docker buildx create --name "$BUILDER" --driver docker-container >/dev/null
    # Der erste Start des Builders scheitert gelegentlich („lease does not exist“); ein zweiter Versuch reicht.
    docker buildx inspect "$BUILDER" --bootstrap >/dev/null 2>&1 ||
      docker buildx inspect "$BUILDER" --bootstrap >/dev/null
    log "Builder $BUILDER, Plattformen: $PLATTFORMEN"
    for p in $PLATTFORMEN; do
      log "Baue $p …"
      docker buildx build --builder "$BUILDER" --platform "$p" -t "$ABBILD-${p#linux/}" --load .
      log "$p fertig: $ABBILD-${p#linux/}"
    done
    log "Multi-Arch-Abbild $ABBILD (aus dem Cache) …"
    docker buildx build --builder "$BUILDER" --platform "${PLATTFORMEN// /,}" -t "$ABBILD" --load .
    for p in $PLATTFORMEN; do
      log "$ABBILD $p: $(docker image inspect --platform "$p" "$ABBILD" --format '{{.Os}}/{{.Architecture}} {{.Id}}')"
    done
    ;;
  aufraeumen)
    for p in $PLATTFORMEN; do docker image rm "$ABBILD-${p#linux/}" >/dev/null 2>&1 || true; done
    docker image rm "$ABBILD" >/dev/null 2>&1 || true
    docker buildx rm "$BUILDER" >/dev/null 2>&1 || true
    log "Entfernt: $ABBILD, $ABBILD-* und Builder $BUILDER"
    ;;
  *)
    echo "Aufruf: scripts/image-lokal.sh bauen|aufraeumen" >&2
    exit 2
    ;;
esac
