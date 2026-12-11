# Packaging

Templates and recipes for installing Hespa through package managers. All of them use the
official GitHub Release archives or build from this repository; none of them is published
to a public package index by the project yet.

| Package | Files | Status |
|---|---|---|
| Homebrew formula | [`homebrew/hespa.rb.in`](homebrew/hespa.rb.in), rendered by [`scripts/render-homebrew-formula.sh`](../scripts/render-homebrew-formula.sh) | Rendered and attached to every release as `hespa.rb` (listed in the signed `SHA256SUMS.txt`). No public tap yet. |
| Nix flake | [`../flake.nix`](../flake.nix) | Source build with the locked `Cargo.lock`. **Untested:** written without a local Nix installation and not built in CI yet. |
| AUR (`hespa-bin`) | [`aur/PKGBUILD.in`](aur/PKGBUILD.in), rendered by [`scripts/render-aur-pkgbuild.sh`](../scripts/render-aur-pkgbuild.sh) | Template only, not on the AUR. The rendering is tested offline; `makepkg` on Arch has **not** been run yet. |

`scripts/test-packaging.sh` (part of `make check` and CI) renders the Homebrew formula and
the PKGBUILD from a fake `SHA256SUMS.txt` and checks that every placeholder is filled and
the results parse.

Hespa never replaces itself when a package manager installed it: it recognizes Homebrew
installs, and the Nix store and `/usr/bin` are not writable by the user. It still reports
new releases; the package manager does the update.

## Homebrew

See [Install → Homebrew](../docs/site/src/getting-started/install.md#option-b-homebrew).
Current Homebrew only installs formulae from a tap (`brew install --formula <url>` is
rejected), so the guide puts the release's `hespa.rb` into a local tap.

## Nix

```bash
nix build github:rawprogress/hespa          # ./result/bin/hespa
nix run github:rawprogress/hespa -- --version
nix profile install github:rawprogress/hespa
```

From a checkout, `nix build` builds the working tree (tracked files only), and
`nix develop` opens a shell with the toolchain. The flake follows `nixos-unstable` because
Hespa needs Rust 1.91 or newer. No `flake.lock` is committed yet; Nix creates one on first
use. Commit it once the flake has been verified on a machine with Nix.

To verify the flake (Linux or macOS with Nix and flakes enabled):

```bash
nix flake check
nix build -L
./result/bin/hespa --version
ls result/share/zsh/site-functions result/share/man/man1
```

## AUR (`hespa-bin`)

Render the PKGBUILD for a release from its signed checksum list:

```bash
tag=vX.Y.Z
curl -fsSLO "https://github.com/rawprogress/hespa/releases/download/$tag/SHA256SUMS.txt" \
  -O "https://github.com/rawprogress/hespa/releases/download/$tag/SHA256SUMS.txt.minisig"
minisign -Vm SHA256SUMS.txt -P RWQwCpJHimub+6+v4itpBB3IhqM0OH4oW2AAQaabpqbuLAv0O2dnM01a
scripts/render-aur-pkgbuild.sh "$tag" SHA256SUMS.txt > PKGBUILD
```

On Arch Linux, set the `Maintainer` line, then:

```bash
makepkg -si                              # build and install locally
makepkg --printsrcinfo > .SRCINFO        # required by the AUR
namcap PKGBUILD ./*.pkg.tar.zst          # optional lint
```

The package installs the glibc release binary to `/usr/bin/hespa`, with bash, zsh and fish
completions, man pages, the license and the changelog.
