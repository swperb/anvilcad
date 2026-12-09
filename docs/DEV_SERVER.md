# The always-on development server

The Ubuntu VM on the NAS (`anvillinux`, see [LINUX_VM.md](LINUX_VM.md)) can double as an
always-on Claude Code machine for AnvilCAD. It runs `claude remote-control` in a checkout of
the repository, so a session can be started from the Claude app on a phone, from
claude.ai/code on a laptop, or from anywhere else signed in to the same account. Claude then
works on the VM, not on the device you typed on, and keeps going after you close the app.

The Linux VM is used rather than the Windows one because it already has CI's Linux toolchain,
the headless harness renders there without a display, and Claude Code, tmux and systemd make
an unattended server simple on Linux.

## Set it up

From a Mac or Linux machine on the Tailnet, in a checkout of the repository:

```bash
scripts/linuxvm/linuxvm devserver setup
```

This needs no input and is safe to run again; it updates what is there. It:

- installs Claude Code (the native build, which updates itself), gh, tmux, Node.js 22 (for
  REA's `npx rea-agents setup`), cargo-deny and gitleaks (for `scripts/security-check.sh`),
  and zig (for `scripts/cross-check.sh`). Downloads of Node.js and gitleaks are checked against
  their published SHA-256 sums;
- clones the repository to `~/dev/anvilcad` with the `third_party/rea` submodule, and sets git's
  name and email to the ones of the checkout you ran it from, for the DCO sign-off;
- installs the user service `anvil-claude-rc`, which runs
  `claude remote-control --spawn worktree --capacity 3` inside a tmux session and restarts it
  whenever it exits. Linger is turned on, so it starts at boot without anyone signing in;
- starts a background `cargo build --workspace --all-targets` into the shared target dir, so the
  first session does not wait for a full build;
- **pins** the VM (see below).

Then sign in, once:

```bash
scripts/linuxvm/linuxvm devserver login
```

Remote Control only works with a claude.ai subscription sign-in. API keys and the long-lived
tokens from `claude setup-token` are refused, so this step cannot be automated. It runs
`claude auth login` (open the URL it prints in any browser, sign in, paste the code back),
then `gh auth login` so sessions can push branches and open pull requests. Then it shows the
Remote Control terminal, where the first start asks to trust the folder and to enable Remote
Control. Answer those, then detach with Ctrl-b d. The server shows up in the Claude app's Code
tab as "AnvilCAD on anvillinux".

## Everyday use

- **Start a session:** in the Claude app or claude.ai/code, pick "AnvilCAD on anvillinux" and
  type. With `--spawn worktree` each new session gets its own git worktree, so several can
  work on different issues at once without touching each other's files. The first session,
  created when the server starts, works in `~/dev/anvilcad` itself.
- **Builds:** every session builds into `~/anvil/target/devserver` (`CARGO_TARGET_DIR`), so a
  new worktree does not rebuild the workspace from scratch or fill the disk. Two sessions that
  build at once take turns on cargo's lock.
- `linuxvm devserver status` shows the service, both sign-ins, free disk and the last lines of
  the Remote Control terminal. `devserver attach` shows that terminal; `devserver restart`
  restarts the service.
- **Signed out:** a Claude sign-in expires eventually, and the service then keeps retrying
  every 30 seconds. Run `devserver login` again.

## Pinned: always on, and what it costs

The NAS has 16 GB: Home Assistant takes 4 GB and each test VM 8 GB, so normally the two test
VMs take turns (`ANVIL_VM_MODE`, [LINUX_VM.md](LINUX_VM.md#memory-one-vm-at-a-time-or-both-at-once)).
An always-on server cannot take turns, so `devserver setup` pins the VM:

- TrueNAS starts it at boot (`autostart`), and
- a pin file on the NAS (`~/.anvil-leases/anvillinux.pinned`) tells `winvm` and `linuxvm`
  never to shut it down to make room. If the Windows VM then does not fit, `winvm` stops with
  a message saying so instead of stopping the Linux VM.

So, while the server is pinned, the Windows VM can run only if memory allows. Until the NAS has
more RAM (24 GB is enough; then set `ANVIL_VM_MODE=parallel`), either:

- `scripts/linuxvm/linuxvm devserver unpin`, run the Windows checks, then
  `scripts/linuxvm/linuxvm devserver pin` and `scripts/linuxvm/linuxvm start`; or
- rely on CI's `windows-latest` job for Windows checks, as CLAUDE.md allows when a VM is not
  available.

`linuxvm stop` and `linuxvm rollback`, asked for by name, still stop a pinned VM.

## Security

- The VM holds a Claude sign-in and a GitHub token that can push to your repositories. Both are
  stored only in the VM, in `~/.claude` and gh's config. Anyone who can SSH into the VM as
  `anvil` can use them. SSH is key-only and reached through the NAS on the Tailnet.
- Remote sessions start in the default permission mode, so file edits and commands ask for
  approval in the app. Choose Accept edits or Auto per session in the app if you want fewer
  prompts. Bypass permissions cannot be chosen from the app.
- Nothing here is exposed to the internet. Remote Control connects outward to Anthropic over
  HTTPS; it opens no listening port on the VM.
