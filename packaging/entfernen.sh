# Läuft in den Linux-Paketen als root, wenn jemand sie entfernt, siehe ablauf/README.md in DcBexter/rust-bausteine.
case $1 in
entfernen)
  # Ein Zeitplan gehört einem Konto. Sein Programm nimmt ihn mit dessen Rechten heraus, root ändert in fremden Ordnern nichts.
  getent passwd | while IFS=: read -r konto _ uid _ _ heim _; do
    if [ -e "$heim/.config/systemd/user/the-cleaner.timer" ] ||
      grep -qs '# the-cleaner$' "/var/spool/cron/crontabs/$konto" "/var/spool/cron/tabs/$konto" "/var/spool/cron/$konto"; then
      if timeout 30 runuser -u "$konto" -- env -i HOME="$heim" XDG_RUNTIME_DIR="/run/user/$uid" \
        /usr/bin/the-cleaner-cli schedule off </dev/null >/dev/null; then
        echo "The Cleaner: Der Zeitplan von $konto ist abgeschaltet. The schedule of $konto is off."
      else
        echo "The Cleaner: Der Zeitplan von $konto ist noch da. The schedule of $konto is still there."
      fi
    fi
  done
  ;;
# Sicherungen von Änderungen mit Adminrechten: nur wenn ausdrücklich alles weg soll
vollstaendig) rm -rf /var/lib/the-cleaner ;;
esac
