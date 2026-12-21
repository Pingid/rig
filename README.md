# rig

Work with your servers over SSH through short aliases: run commands, open
shells, copy files and forward ports, with TAB completion that reaches into the
remote machine.

```sh
rig alias add prod root@165.227.230.38 -i ~/.ssh/prod_ed25519
rig prod: systemctl status caddy
rig cp ./dist/ prod:/var/www/site
rig tunnel 5432
```

## Install

### Homebrew

```sh
brew tap Pingid/rig https://github.com/Pingid/rig
brew install rig
```

### Nix

```sh
nix profile install github:Pingid/rig
# or, without installing:
nix run github:Pingid/rig -- --help
```

Homebrew and Nix both install the prebuilt binary from the
[latest release](https://github.com/Pingid/rig/releases), so neither needs a
Rust toolchain. The Nix build additionally adds `ssh`, `tar` and `rsync` to the
end of the wrapped binary's `PATH`, so it works on a minimal profile. Your own
`ssh` still comes first, so macOS-only options such as `UseKeychain` in
`~/.ssh/config` keep working. (If a release predates the binary assets, Nix
falls back to building from source.)

### Cargo

```sh
cargo install --git https://github.com/Pingid/rig
```

`rig` uses the system `ssh`, so `~/.ssh/config`, your agent and
`known_hosts` all keep working.

## Usage

### Aliases

```sh
rig alias add prod root@165.227.230.38:2222 -i ~/.ssh/id_ed25519
rig alias add staging deploy@staging.example.com
echo "$PASS" | rig alias add box root@10.0.0.8 --password-stdin
rig alias add prod root@new-host --force     # replace an existing alias
rig alias list
rig alias remove staging
```

A target is `[user@]host[:port]`. Alias names can't contain `:`, `/` or spaces.
A password given with `--password-stdin` is stored in plain text in
`rig.toml` (written with mode `0600`). Prefer a key where you can.

### Choosing a server

```sh
rig use                   # show the active target
rig use prod              # make prod the default
rig use prod:/var/www     # ...and start commands in /var/www
```

When a command doesn't name a server, rig picks one in this order:

1. `-t <alias[:dir]>`, or an `alias:[dir]` shorthand on the command line
2. the `default` saved by `rig use`
3. the only alias, if exactly one is configured

### Running commands

```sh
rig : ls -la                       # on the default server
rig prod: systemctl status caddy   # on a specific server
rig prod:/var/www ./deploy.sh      # ...in a working directory
rig :/var/www git status           # default server, other directory
rig run -t prod uptime             # long form

rig prod:                          # open a login shell
rig prod:/var/www                  # ...starting in /var/www
rig -i : htop                      # allocate a TTY for interactive programs
```

The exit status of the remote command is passed through.

### Copying files

```sh
rig cp ./data prod:/root/backups           # creates /root/backups/data
rig cp ./dist/ prod:/var/www/site          # trailing slash: copy the contents
rig cp prod:~/logs/ ./logs --progress      # show bytes and speed
rig cp staging:/var/backups/db.dump prod:/var/restore   # server to server
rig cp ./big prod:/srv --rsync             # skip files already there
```

`cp` streams `tar` over SSH, compressed unless you pass `--fast`. `--rsync`
uses `rsync` instead, for local-to-server copies. To name a local path that
contains `:`, prefix it with `./`.

### Forwarding a port

```sh
rig tunnel 5432               # localhost:5432 -> server's localhost:5432
rig tunnel 8080:3000          # localhost:8080 -> server's localhost:3000
rig tunnel -t staging 6379
```

The tunnel stays open until you press Ctrl-C.

### Shell completion

Homebrew installs completions for bash, zsh and fish automatically. For other
installs, wire them up yourself:

```sh
source <(COMPLETE=zsh rig)      # ~/.zshrc
source <(COMPLETE=bash rig)     # ~/.bashrc
COMPLETE=fish rig | source      # ~/.config/fish/config.fish
```

TAB then completes alias names, remote paths after `alias:`, and remote
commands and their flags. The flags come from the server's `fish` if it has
one, and otherwise from `bash`, which completes only file names. Lookups reuse
one SSH connection and give up after 5 seconds.

## Configuration

rig reads the nearest `rig.toml` walking up from the current directory, and
falls back to `${XDG_CONFIG_HOME:-~/.config}/rig/rig.toml`. Commands that
change the config write to that same file, so a project can keep its own
aliases and default in a `rig.toml` at its root.

```toml
default = "prod:/var/www"

[alias.prod]
host = "165.227.230.38"
user = "root"
port = 2222
key_file = "~/.ssh/prod_ed25519"

[alias.staging]
host = "10.0.0.5"
user = "deploy"
```

Only `host` is required. You can edit the file by hand. When rig itself
writes it, it uses inline tables.

## Development

```sh
nix develop                              # cargo, clippy, rustfmt on PATH
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
nix flake check                          # build + tests + fmt + clippy
```

The integration tests in `tests/cli.rs` run the real binary against a
throwaway config. A fake `ssh` on `PATH` runs the "remote" command locally, so
the tests need no server. The completion tests need `fish` installed, because
only fish provides flag completions.

## Releasing

1. Bump `version` in `Cargo.toml`, then run `cargo check` to update `Cargo.lock`.
2. Commit both files.
3. Push a tag matching `v*.*.*` (e.g. `v0.2.0`).

The [release workflow](.github/workflows/release.yml) first checks that the
`Cargo.toml` version matches the tag. It then builds a static Linux binary
(`x86_64`/`aarch64`) and a macOS binary (`x86_64`/`aarch64`), attaches them to a
GitHub release as `rig-<version>-<target>.tar.gz`, and commits the new version,
URLs and checksums into `Formula/rig.rb` (rendered from `Formula/rig.rb.template`)
and `release-hashes.json`, which the [Nix flake](flake.nix) reads. Homebrew and
Nix install the binaries from that release.
