#!/usr/bin/env bash
# Turns the Ubuntu VM into an always-on Claude Code development server for AnvilCAD: Claude
# Code, the tools CLAUDE.md asks for (gh, cargo-deny, gitleaks, zig, Node.js 22 for REA), a
# checkout of the repository, and a systemd user service that keeps `claude remote-control`
# running there, so sessions can be started from the Claude app or claude.ai/code.
#
# Run through `scripts/linuxvm/linuxvm devserver setup`; safe to run again (it updates). It
# needs no input: the two sign-ins (Claude and GitHub) are done afterwards by
# `linuxvm devserver login`. See docs/DEV_SERVER.md.
#
# Settings, from the environment:
#   DEVSERVER_REPO_URL   repository to clone (default https://github.com/swperb/anvilcad.git)
#   DEVSERVER_DIR        where to clone it (default ~/dev/anvilcad; never $HOME itself, which
#                        Claude Code will not trust as a workspace)
#   DEVSERVER_NAME       name the Remote Control server shows in the app
#   DEVSERVER_CAPACITY   most sessions at once (default 3; the VM has 8 GB and Rust builds are
#                        heavy)
#   DEVSERVER_GIT_NAME, DEVSERVER_GIT_EMAIL   git identity for commits (DCO sign-off)
#   DEVSERVER_GITLEAKS_VERSION   pin gitleaks (default: the latest release)
#   DEVSERVER_SKIP_SERVICE=1   install the tools only (used to test this script off the VM)
#   DEVSERVER_SKIP_WARM=1      do not start the background `cargo build` that warms the cache
set -euo pipefail

REPO_URL="${DEVSERVER_REPO_URL:-https://github.com/swperb/anvilcad.git}"
DIR="${DEVSERVER_DIR:-$HOME/dev/anvilcad}"
NAME="${DEVSERVER_NAME:-AnvilCAD on $(hostname -s)}"
CAPACITY="${DEVSERVER_CAPACITY:-3}"
LOCAL="$HOME/.local"
STATE="$HOME/anvil/devserver"
ARCH="$(uname -m)"
case "$ARCH" in x86_64) NODE_ARCH=x64 GL_ARCH=x64 ;; aarch64) NODE_ARCH=arm64 GL_ARCH=arm64 ;; *) echo "devserver: unsupported CPU $ARCH" >&2; exit 1 ;; esac

say() { echo "devserver: $*"; }
mkdir -p "$LOCAL/bin" "$STATE"
export PATH="$LOCAL/bin:$LOCAL/node/bin:$HOME/.cargo/bin:$PATH"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# Downloads $1 to $2 and checks it against the SHA-256 in $3 (a checksum list, as published
# next to the release) for the file name $4.
fetch_verified() {
  local url="$1" out="$2" sums="$3" name="$4" want got
  curl -fsSL "$url" -o "$out"
  want="$(awk -v n="$name" '$2 == n || $2 == "*" n { print $1 }' "$sums")"
  got="$(sha256sum "$out" | cut -d' ' -f1)"
  [ -n "$want" ] && [ "$want" = "$got" ] || { echo "devserver: checksum mismatch for $name" >&2; exit 1; }
}

# --- System packages -------------------------------------------------------------------------
# tmux holds the Remote Control server's terminal; gh pushes branches and opens pull requests.
if ! command -v gh >/dev/null 2>&1 || ! command -v tmux >/dev/null 2>&1; then
  say "installing tmux, git, jq and gh"
  if [ ! -f /etc/apt/sources.list.d/github-cli.list ]; then
    sudo install -d -m 755 /etc/apt/keyrings
    curl -fsSL https://cli.github.com/packages/githubcli-archive-keyring.gpg |
      sudo tee /etc/apt/keyrings/githubcli-archive-keyring.gpg >/dev/null
    sudo chmod go+r /etc/apt/keyrings/githubcli-archive-keyring.gpg
    echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/githubcli-archive-keyring.gpg] https://cli.github.com/packages stable main" |
      sudo tee /etc/apt/sources.list.d/github-cli.list >/dev/null
  fi
  sudo apt-get update -qq
  sudo DEBIAN_FRONTEND=noninteractive apt-get install -y -qq tmux git jq gh >/dev/null
fi

# --- Rust (provision.sh normally did this already) ------------------------------------------
if [ ! -x "$HOME/.cargo/bin/rustup" ]; then
  say "installing Rust"
  curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable -c rustfmt -c clippy
fi

# --- Node.js 22, for REA (`npx rea-agents setup`, see CLAUDE.md) -----------------------------
# The official build, checked against nodejs.org's SHASUMS256.txt. Ubuntu's own is too old.
if ! "$LOCAL/node/bin/node" --version 2>/dev/null | grep -q '^v22\.'; then
  say "installing Node.js 22"
  base=https://nodejs.org/dist/latest-v22.x
  curl -fsSL "$base/SHASUMS256.txt" -o "$TMP/node.sums"
  file="$(awk -v a="linux-$NODE_ARCH.tar.xz" '$2 ~ a"$" { print $2 }' "$TMP/node.sums" | head -1)"
  fetch_verified "$base/$file" "$TMP/$file" "$TMP/node.sums" "$file"
  rm -rf "$LOCAL/node" && mkdir -p "$LOCAL/node"
  tar -xJf "$TMP/$file" -C "$LOCAL/node" --strip-components=1
fi

# --- gitleaks and cargo-deny, for scripts/security-check.sh -----------------------------------
if ! command -v gitleaks >/dev/null 2>&1; then
  say "installing gitleaks"
  # The latest tag, from where /releases/latest redirects (no API call, so no rate limit),
  # unless DEVSERVER_GITLEAKS_VERSION pins one.
  if [ -n "${DEVSERVER_GITLEAKS_VERSION:-}" ]; then tag="v${DEVSERVER_GITLEAKS_VERSION#v}"
  else
    tag="$(curl -fsSLI -o /dev/null -w '%{url_effective}' https://github.com/gitleaks/gitleaks/releases/latest)"
    tag="${tag##*/}"
  fi
  ver="${tag#v}"
  rel="https://github.com/gitleaks/gitleaks/releases/download/$tag"
  curl -fsSL "$rel/gitleaks_${ver}_checksums.txt" -o "$TMP/gl.sums"
  fetch_verified "$rel/gitleaks_${ver}_linux_${GL_ARCH}.tar.gz" "$TMP/gl.tgz" "$TMP/gl.sums" "gitleaks_${ver}_linux_${GL_ARCH}.tar.gz"
  tar -xzf "$TMP/gl.tgz" -C "$LOCAL/bin" gitleaks
fi
if ! command -v cargo-deny >/dev/null 2>&1; then
  say "installing cargo-deny (a few minutes)"
  cargo install --locked --quiet cargo-deny
fi

# --- zig, for scripts/cross-check.sh ----------------------------------------------------------
if ! command -v zig >/dev/null 2>&1; then
  say "installing zig"
  if command -v snap >/dev/null 2>&1 && sudo snap install zig --classic --beta >/dev/null 2>&1; then :
  else echo "devserver: could not install zig with snap; cross-check.sh will not run until it is installed" >&2; fi
fi

# --- Claude Code, the native build (it updates itself in the background) -----------------------
if ! command -v claude >/dev/null 2>&1; then
  say "installing Claude Code"
  curl -fsSL https://claude.ai/install.sh | bash
fi
claude --version

# --- The repository -----------------------------------------------------------------------
if [ ! -d "$DIR/.git" ]; then
  say "cloning $REPO_URL into $DIR"
  mkdir -p "$(dirname "$DIR")"
  git clone -q "$REPO_URL" "$DIR"
else
  # Only fast-forward a clean main; never touch work in progress.
  if [ "$(git -C "$DIR" branch --show-current)" = main ] && [ -z "$(git -C "$DIR" status --porcelain)" ]; then
    git -C "$DIR" pull -q --ff-only || say "could not fast-forward $DIR; left as it is"
  fi
fi
git -C "$DIR" submodule update --init -q third_party/rea || say "could not fetch third_party/rea; run git submodule update --init third_party/rea later"
[ -n "${DEVSERVER_GIT_NAME:-}" ] && git config --global user.name "$DEVSERVER_GIT_NAME"
[ -n "${DEVSERVER_GIT_EMAIL:-}" ] && git config --global user.email "$DEVSERVER_GIT_EMAIL"
git config --global init.defaultBranch main

# Every session builds into one target dir, so a new worktree does not rebuild the workspace
# from scratch or fill the disk with copies of it. Cargo's lock makes concurrent builds wait
# for each other instead of clobbering.
TARGET="$HOME/anvil/target/devserver"
mkdir -p "$TARGET"

# --- The Remote Control service ---------------------------------------------------------------
# The loop keeps `claude remote-control` running: it exits when signed out, after a long
# network outage, or once a background update replaces the binary, and each time it is
# started again. It runs inside tmux so it has the terminal its first-run questions need;
# `linuxvm devserver login` attaches to answer them.
cat > "$STATE/rc-loop.sh" <<EOF
#!/usr/bin/env bash
# Written by scripts/linuxvm/devserver.sh; rewritten on every setup.
export PATH="$LOCAL/bin:$LOCAL/node/bin:$HOME/.cargo/bin:/usr/local/bin:/usr/bin:/bin"
export CARGO_TARGET_DIR="$TARGET"
# Remote Control refuses API-key auth; never let one leak in from the environment.
unset ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN
cd "$DIR"
while :; do
  echo "[\$(date -Is)] starting claude remote-control"
  claude remote-control --name "$NAME" --spawn worktree --capacity $CAPACITY || true
  echo "[\$(date -Is)] claude remote-control exited; if it says you are signed out, run"
  echo "  scripts/linuxvm/linuxvm devserver login   (from your Mac)"
  echo "restarting in 30 s"
  sleep 30
done
EOF
chmod +x "$STATE/rc-loop.sh"

if [ "${DEVSERVER_SKIP_SERVICE:-}" != 1 ]; then
  mkdir -p "$HOME/.config/systemd/user"
  cat > "$HOME/.config/systemd/user/anvil-claude-rc.service" <<EOF
[Unit]
Description=Claude Code Remote Control for AnvilCAD (scripts/linuxvm/devserver.sh)
After=network-online.target

[Service]
Type=forking
# Its own tmux socket, so it never mixes with a tmux you start over SSH.
ExecStart=/usr/bin/tmux -L claude-rc new-session -d -s rc -x 200 -y 50 $STATE/rc-loop.sh
ExecStop=/usr/bin/tmux -L claude-rc kill-server
Restart=always
RestartSec=30

[Install]
WantedBy=default.target
EOF
  # Linger starts the user's services at boot, without anyone signing in.
  sudo loginctl enable-linger "$USER"
  systemctl --user daemon-reload
  systemctl --user enable anvil-claude-rc.service >/dev/null 2>&1
  systemctl --user restart anvil-claude-rc.service
  say "anvil-claude-rc.service is $(systemctl --user is-active anvil-claude-rc.service)"
fi

# --- Warm the build cache, so the first session does not wait for a full build ---------------
if [ "${DEVSERVER_SKIP_WARM:-}" != 1 ]; then
  say "warming the build cache in the background (log: $STATE/warm.log)"
  (cd "$DIR" && CARGO_TARGET_DIR="$TARGET" nohup sh -c 'cargo build --workspace --all-targets' >"$STATE/warm.log" 2>&1 &)
fi

for t in claude gh tmux node gitleaks cargo-deny zig; do
  if command -v "$t" >/dev/null 2>&1; then printf '  %-11s %s\n' "$t" "$(command -v "$t")"; else printf '  %-11s missing\n' "$t"; fi
done
if [ "$(claude auth status 2>/dev/null | jq -r .loggedIn 2>/dev/null)" = true ] && gh auth status >/dev/null 2>&1; then
  say "done; signed in to Claude and GitHub"
else
  say "done; next, from your Mac: scripts/linuxvm/linuxvm devserver login"
fi
