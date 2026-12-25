#!/bin/sh
# Ruft rust-pakete.yml aus DcBexter/rust-bausteine nach dem Bauen auf.
set -eu
if [ "$1" = Windows ]; then
  # Das Programm fürs Terminal gibt es auch einzeln, die Update-Funktion lädt es unter diesem Namen.
  cp target/release/the-cleaner-cli.exe dist/
  dist/the-cleaner-cli.exe --version | grep -F "$VERSION"
else
  # Die Frage von polkit gehört nur in Pakete, die root einspielt: Aus dem Archiv heraus liest sie niemand.
  for archiv in dist/*.tar.gz; do
    gunzip "$archiv"
    tar --delete -f "${archiv%.gz}" share/polkit-1
    gzip -9n "${archiv%.gz}"
    tar -tzf "$archiv"
  done
fi
ls -l dist
