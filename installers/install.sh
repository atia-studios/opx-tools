#!/usr/bin/env bash
source "$(dirname "$0")/unix-common.sh" || exit 7
[[ $# == 6 && $1 == --version && $3 == --binary && $5 == --sha256 ]] || die 'Usage: install.sh --version VERSION --binary FILE --sha256 TRUSTED_HEX'
version=$2; src=$4; expected=$6
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && $expected =~ ^[0-9a-f]{64}$ ]] || die 'Invalid version or lowercase SHA-256'
[[ -f $src && ! -L $src ]] || die 'Missing or linked source binary'
arch=$(uname -m)
if [[ $os == Darwin && $(sysctl -in sysctl.proc_translated) == 1 ]]; then arch=arm64; fi
stage=$(mktemp -d "$HOME/.opx-install.XXXXXXXX") || die 'Cannot stage binary'
trap 'rm -f "$stage/opx-connect"; rmdir "$stage"' EXIT
candidate=$stage/opx-connect
cp "$src" "$candidate" || die 'Cannot stage binary'
if command -v shasum >/dev/null; then hash=$(shasum -a 256 < "$candidate"); else hash=$(sha256sum < "$candidate"); fi
[[ ${hash%% *} == "$expected" ]] || die 'Binary SHA-256 mismatch; nothing installed'
kind=$(LC_ALL=C file -b "$candidate")
case "$os/$arch/$kind" in Darwin/arm64/Mach-O*arm64*|Darwin/x86_64/Mach-O*x86_64*|Linux/x86_64/ELF*'x86-64'*|Linux/aarch64/ELF*'aarch64'*) ;; *) die 'Binary does not match native OS and architecture';; esac
chmod 700 "$candidate"
[[ $("$candidate" --version) == "opx-connect $version" ]] || die 'Binary failed version check'
"$candidate" init || die 'Initialization failed; previous executable preserved'
# init has validated the destination. Stage beside it so rename cannot cross volumes.
slot=$(mktemp "$bin/.connect-install.XXXXXXXX") || die 'Cannot stage in bin'
trap 'rm -f "$slot" "$candidate"; rmdir "$stage"' EXIT
cp "$candidate" "$slot" && chmod 700 "$slot" && "$slot" --version >/dev/null && mv -f "$slot" "$exe" || die 'Cannot install executable'
[[ $("$exe" --version) == "opx-connect $version" ]] || die 'Installed executable failed to start'
"$exe" daemon install || die 'Could not apply the current-user manager startup preference'
shell=${SHELL:-}
case ${shell##*/} in
    zsh) if [[ ${ZDOTDIR:-$HOME} == "$HOME" ]]; then add_line "$HOME/.zshrc"; else manual; fi;;
    bash) add_line "$HOME/.bashrc"; for f in .bash_profile .bash_login .profile; do if [[ -e $HOME/$f || -L $HOME/$f ]]; then break; fi; done; add_line "$HOME/$f";;
    *) manual;;
esac
printf 'Installed %s at %s. Open a new terminal.\n' "$version" "$exe"
