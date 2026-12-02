#!/usr/bin/env bash
source "$(dirname "$0")/unix-common.sh" || exit 7
[[ $# == 0 ]] || die 'Usage: uninstall.sh'
if [[ -x $exe ]]; then "$exe" daemon uninstall || die 'Could not stop and remove the current-user manager startup integration'; fi
rm -f "$exe" || die 'Cannot remove executable'
shopt -s nullglob dotglob
others=("$bin"/*)
if (( ${#others[@]} == 0 )); then
    for f in .zshrc .bashrc .bash_profile .bash_login .profile; do
        f=$HOME/$f
        if safe "$f" file && [[ -f $f ]] && grep -Fxq "$line" "$f"; then
            # Preserve every other byte; edit only a regular, singly linked user file.
            OPX_LINE="$line" perl -ni -e 'print unless $_ eq "$ENV{OPX_LINE}\n"' -- "$f" || die "Could not remove managed line in $f"
        fi
    done
fi
printf '%s\n' 'OPX Connect removed. Local configuration preserved.'
