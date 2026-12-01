#!/usr/bin/env bash
# Run from repository root with an already-built native executable.
set -eu
src=$1; home=$(mktemp -d); trap 'rm -rf "$home"' EXIT
export HOME=$home SHELL=/bin/zsh ZDOTDIR=$home
if command -v shasum >/dev/null; then digest=$(shasum -a 256 < "$src"); else digest=$(sha256sum < "$src"); fi
install() { bash installers/install.sh --version 0.1.0 --binary "$src" --sha256 "$1"; }
uninstall() { bash installers/uninstall.sh; }
uninstall
if install "$(printf '%064d' 0)"; then exit 1; fi
[[ ! -e $HOME/.opx ]]
printf '# unrelated profile line\n' > "$HOME/.zshrc"
install "${digest%% *}"; install "${digest%% *}"
root=$HOME/.opx; exe=$root/bin/opx-connect
[[ $(grep -Fc 'OPX Connect managed PATH' "$HOME/.zshrc") == 1 ]]
if command -v zsh >/dev/null; then zsh -ic '[[ $(command -v opx-connect) == "$HOME/.opx/bin/opx-connect" ]]'; fi
source "$HOME/.zshrc"; source "$HOME/.zshrc"
[[ $(command -v opx-connect) == "$exe" ]]
config=$root/config/connect.json; cp "$config" "$HOME/original"; printf 'bad json' > "$config"
if install "${digest%% *}"; then exit 1; fi
[[ $("$exe" --version) == 'opx-connect 0.1.0' && $(<"$config") == 'bad json' ]]
cp "$HOME/original" "$config"; touch "$root/keep" "$root/bin/other-tool"; uninstall
[[ ! -e $exe && -e $root/keep && -e $root/bin/other-tool ]]; grep -Fq 'OPX Connect managed PATH' "$HOME/.zshrc"
rm "$root/bin/other-tool"; uninstall; uninstall
[[ $(<"$HOME/.zshrc") == '# unrelated profile line' ]]; cmp "$config" "$HOME/original"
install "${digest%% *}"; cmp "$config" "$HOME/original"; "$exe" status --json
uninstall; mv "$root/bin" "$HOME/original-bin"; ln -s "$HOME/original-bin" "$root/bin"
if install "${digest%% *}" || uninstall; then exit 1; fi
printf '%s\n' 'Isolated Unix installer checks passed.'
