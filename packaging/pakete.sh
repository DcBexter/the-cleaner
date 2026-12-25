#!/bin/sh
# Ruft rust-pakete.yml aus DcBexter/rust-bausteine nach dem Bauen auf.
set -eu
if [ "$1" = Windows ]; then
  # Das Programm fürs Terminal gibt es auch einzeln, die Update-Funktion lädt es unter diesem Namen.
  cp target/release/the-cleaner-cli.exe dist/
  dist/the-cleaner-cli.exe --version | grep -F "$VERSION"
else
  # Die Frage von polkit gehört nur in Pakete, die root einspielt: Aus dem Archiv heraus liest sie niemand.
  archiv=dist/The-Cleaner-Linux-x86_64.tar
  gunzip "$archiv.gz"
  tar --delete -f "$archiv" share/polkit-1
  gzip -9n "$archiv"
  tar -tzf "$archiv.gz"
fi
ls -l dist
