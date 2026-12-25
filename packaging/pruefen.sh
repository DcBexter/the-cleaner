#!/bin/sh
# Ruft rust-pakete.yml aus DcBexter/rust-bausteine im Container als root nach dem Installieren und nach dem Entfernen auf.
frage=/usr/share/polkit-1/actions/io.github.dcbexter.the-cleaner.policy
if [ "$1" = installiert ]; then
  the-cleaner-cli --version
  # sucht nur, ändert nichts
  the-cleaner-cli scan --json >/dev/null

  # Ohne ein Fenster oder Terminal, das ihn ruft, tut der Helfer mit Adminrechten nichts, auch nicht für root.
  if the-cleaner-cli helper </dev/null; then exit 1; fi
  if echo '{"Undo":{"run":1}}' | the-cleaner-cli helper; then exit 1; fi
  test ! -e /var/lib/the-cleaner

  # Die Frage nach dem Passwort nennt genau das Programm, das hier liegt, und nur root kann eines der beiden ändern.
  programm=$(sed -n 's|.*policykit.exec.path">\(.*\)</annotate>.*|\1|p' "$frage")
  test "$programm" = /usr/bin/the-cleaner-cli
  test "$(stat -c '%u %a' "$programm")" = '0 755'
  test "$(stat -c '%u %a' "$frage")" = '0 644'
else
  # auch außerhalb von /usr bleibt nichts zurück
  test -z "$(find /etc /opt /usr /var -name '*the-cleaner*')"
fi
