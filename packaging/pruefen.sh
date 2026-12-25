#!/bin/sh
# Ruft rust-pakete.yml aus DcBexter/rust-bausteine im Container als root auf: nach dem Installieren, nach dem Entfernen und
# nachdem eines der beiden Pakete das andere abgelöst hat.
frage=/usr/share/polkit-1/actions/io.github.dcbexter.the-cleaner.policy
daten=/var/lib/the-cleaner
timer=/home/probe/.config/systemd/user/the-cleaner.timer
kennt_zeitplan() { the-cleaner-cli --help | grep -q schedule; }
zeitplan() { runuser -u probe -- crontab -l 2>/dev/null | grep '# the-cleaner$'; }

case $1 in
installiert)
  the-cleaner-cli --version
  # ohne Terminal und Bildschirm ist auch mit dem kurzen Namen das Terminalprogramm gemeint
  test "$(the-cleaner --version)" = "$(the-cleaner-cli --version)"
  # sucht nur, ändert nichts
  the-cleaner-cli scan --json >/dev/null

  # Ohne ein Fenster oder Terminal, das ihn ruft, tut der Helfer mit Adminrechten nichts, auch nicht für root.
  if the-cleaner-cli helper </dev/null; then exit 1; fi
  if echo '{"Undo":{"run":1}}' | the-cleaner-cli helper; then exit 1; fi
  test ! -e "$daten"

  # Die Frage nach dem Passwort nennt genau das Programm, das hier liegt, und nur root kann eines der beiden ändern.
  programm=$(sed -n 's|.*policykit.exec.path">\(.*\)</annotate>.*|\1|p' "$frage")
  test "$programm" = /usr/bin/the-cleaner-cli
  test "$(stat -c '%u %a' "$programm")" = '0 755'
  test "$(stat -c '%u %a' "$frage")" = '0 644'

  # daran sehen die Schritte danach, was bleibt und was mitgeht
  mkdir "$daten"
  if kennt_zeitplan; then
    # Beides bringt jedes eingerichtete System mit, nur die Abbilder nicht. Den Ordner legt openSUSE erst beim Start an.
    if command -v apt-get; then apt-get install -qy cron
    elif command -v dnf; then dnf install -qy cronie util-linux
    else zypper -nq install cronie util-linux && mkdir -p /var/spool/cron/tabs; fi >/dev/null
    id probe || useradd -m probe
    runuser -u probe -- env HOME=/home/probe the-cleaner-cli schedule weekly
    zeitplan
    # dazu einer von systemd, das es im Container nicht gibt
    mkdir -p /run/systemd/system
    runuser -u probe -- sh -c "mkdir -p ${timer%/*} && echo > $timer"
  else
    echo '::warning::Diese Fassung kennt den Befehl schedule noch nicht, sein Entfernen ist nicht geprüft'
  fi
  ;;
gewechselt)
  test -d "$daten"
  if kennt_zeitplan; then
    zeitplan
    test -e "$timer"
  fi
  ;;
entfernt)
  if zeitplan; then exit 1; fi
  test ! -e "$timer"
  rm -rf /run/systemd
  # Sicherungen gehen nur mit, wenn alles weg soll. Das gibt es allein unter Debian und Ubuntu.
  test -d "$daten"
  if command -v dpkg; then dpkg --purge the-cleaner the-cleaner-cli; else rmdir "$daten"; fi
  # auch außerhalb von /usr bleibt nichts zurück
  test -z "$(find /etc /opt /usr /var -name '*the-cleaner*')"
  ;;
esac
