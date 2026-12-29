# Sourced by the root installer after binary ownership checks and installation.
if [ "$DRY" = 1 ]; then
  echo "  would write $ARTIFACTS_UNIT and keep any existing artifacts.json"
else
  (
    umask 077
    cat >"$ARTIFACTS_UNIT" <<UNIT
$MARKER
[Unit]
Description=Braind temporary artifacts and expiry sweep
After=network.target
StartLimitIntervalSec=0

[Service]
Environment="BRAIND_HOME=$HOME_DIR"
ExecStart="$ARTIFACTS_BIN" serve
UMask=0077
Restart=always
RestartSec=5
NoNewPrivileges=yes

[Install]
WantedBy=default.target
UNIT
    if [ ! -e "$HOME_DIR/artifacts.json" ]; then
      origin=http://127.0.0.1:18781
      if [ -n "$ARTIFACTS_HOST" ]; then origin="https://$ARTIFACTS_HOST"; fi
      (set -C; printf '{"origin":"%s","port":18781}\n' "$origin" >"$HOME_DIR/artifacts.json")
    fi
  )
fi

# Keep proxy ownership, DNS, TLS and interface choices with the host operator.
if [ "$FERRON" = 1 ]; then
  if [ ! -x "$BIN/ferron" ] && ! command -v ferron >/dev/null; then
    # Upstream 2.8.1. crates.io's package named ferron is a placeholder.
    run cargo install --locked --root "$PREFIX" --git https://github.com/ferronweb/ferron \
      --rev 8ac3f138f1a37c2c18bb74338d718e06946dcb83 ferron
  fi
  site="$HOME_DIR/artifacts.kdl"
  if [ "$DRY" = 1 ]; then
    echo "  would prepare $site for $ARTIFACTS_HOST"
  elif [ ! -e "$site" ]; then
    (umask 077; set -C; cat >"$site" <<SITE
// Include inside this host's Ferron configuration after reviewing DNS,
// TLS and network access. For an existing wildcard, set auto_tls #false.
$ARTIFACTS_HOST {
    compressed
    proxy "http://127.0.0.1:18781/"
}
SITE
    )
  fi
  say "Review and include $site in your host's Ferron configuration. DNS and TLS remain host-managed."
fi
