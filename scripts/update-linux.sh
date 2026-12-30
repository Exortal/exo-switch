# Included by updater.rs with quoted paths, the original PID and flags.
# Only poll process state. Never signal a PID that might already be reused.
set -u
umask 077
ui_running() {
  for exe in /proc/[0-9]*/exe; do
    if [ "$(readlink "$exe" 2>/dev/null)" = "$DIR/exo-switch-ui" ]; then return 0; fi
  done
  return 1
}

install_bundle() {
  work=$(mktemp -d "$DIR/.exo-upd-XXXXXX") || return 1
  mkdir "$work/files" || return 1
  tar --no-same-owner -xzf "$STAGED" -C "$work/files" || return 1
  new_bin=$(find "$work/files" -maxdepth 3 -type f -name exo-switch -print -quit)
  new_ui=$(find "$work/files" -maxdepth 3 -type f -name exo-switch-ui -print -quit)
  [ -n "$new_bin" ] && chmod 0755 "$new_bin" || return 1
  if [ -z "$new_ui" ]; then
    mv -fT "$new_bin" "$TARGET"
    return $?
  fi
  chmod 0755 "$new_ui" || return 1
  i=0
  while ui_running; do
    [ "$i" -lt 40 ] || return 1
    sleep 0.25
    i=$((i + 1))
  done
  # The old program remains reachable while each rename is atomic. On a
  # failed second rename, put it back or retain the backup for manual recovery.
  ln "$TARGET" "$work/previous" || return 1
  mv -fT "$new_bin" "$TARGET" || return 1
  if ! mv -fT "$new_ui" "$DIR/exo-switch-ui"; then
    mv -fT "$work/previous" "$TARGET" || work=''
    return 1
  fi
}

i=0
while kill -0 "$OWNER" 2>/dev/null; do
  if [ "$i" -ge 40 ]; then
    rm -f "$STAGED" "$MARKER" "$MARKER.reopen" "$0"
    exit 1
  fi
  sleep 0.25
  i=$((i + 1))
done
work=''
if [ "$BUNDLE" = 1 ]; then
  install_bundle
  [ -n "$work" ] && rm -rf -- "$work"
else
  chmod 0755 "$STAGED" && mv -fT "$STAGED" "$TARGET"
fi
reopen=0
if [ -f "$MARKER.reopen" ]; then reopen=1; fi
rm -f "$STAGED" "$MARKER" "$MARKER.reopen"
if [ -x "$TARGET" ]; then
  nohup "$TARGET" $LAUNCH_FLAG </dev/null >/dev/null 2>&1 &
  if [ -n "$LAUNCH_FLAG" ] && [ "$reopen" -eq 1 ] && [ -x "$DIR/exo-switch-ui" ]; then
    sleep 0.5
    nohup "$DIR/exo-switch-ui" </dev/null >/dev/null 2>&1 &
  fi
fi
rm -f "$0"
