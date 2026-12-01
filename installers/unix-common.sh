# Shared by the two Bash entry points. Never source a user's shell profile.
set -eu
umask 077
die() { printf '%s\n' "$*" >&2; exit 7; }
case ${HOME:-}/ in /*/../*|*/../*|//|[!/]*) die 'Expected an absolute user home';; esac
[[ -n ${HOME:-} && $HOME != / ]] || die 'Missing user home'
os=$(uname -s)
case $os in Darwin|Linux) ;; *) die 'Unsupported OS';; esac
safe() {
    local p=$1 mode links
    [[ ! -L $p ]] || return 1
    [[ -e $p ]] || return 0
    [[ -O $p ]] || return 1
    if [[ $2 == dir ]]; then [[ -d $p ]] || return 1; else [[ -f $p ]] || return 1; fi
    if [[ $os == Darwin ]]; then read -r mode links < <(stat -f '%Lp %l' "$p"); else read -r mode links < <(stat -c '%a %h' "$p"); fi
    (( (8#$mode & 022) == 0 )) && [[ $2 == dir || $links == 1 ]]
}
root=$HOME/.opx; bin=$root/bin; exe=$bin/opx-connect
for p in "$HOME" "$root" "$bin"; do safe "$p" dir || die "Unsafe directory: $p"; done
safe "$exe" file || die 'Unsafe executable destination'
line='case ":$PATH:" in *":$HOME/.opx/bin:"*) ;; *) export PATH="$HOME/.opx/bin:$PATH" ;; esac # OPX Connect managed PATH'
manual() { printf '%s\n' 'Automatic PATH setup skipped. For Bash/Zsh/sh, add this to your shell startup file:' "$line" 'For fish: fish_add_path --prepend "$HOME/.opx/bin"' >&2; }
add_line() {
    local f=$1
    safe "$f" file || { manual; return; }
    if [[ -f $f ]] && grep -Fxq "$line" "$f"; then return; fi
    if [[ -s $f && -n $(tail -c 1 "$f") ]]; then manual; return; fi
    printf 'Adding OPX Connect PATH integration to %s\n' "$f"
    printf '%s\n' "$line" >> "$f" || manual
}
