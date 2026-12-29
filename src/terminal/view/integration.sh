# Runs in a separate SSH PTY. Keep hooks out of the user's startup files.
case "${SHELL##*/}" in
    bash|zsh) ;;
    *) exit 64 ;;
esac
_wq_tmp=$(mktemp -d /tmp/wqshell.XXXXXXXX) || exit 1
trap 'rm -f "$_wq_tmp/.zshrc" "$_wq_tmp/.zshenv" "$_wq_tmp/bashrc"; rmdir "$_wq_tmp" 2>/dev/null || :' EXIT
trap 'exit 1' HUP TERM
if [ "${SHELL##*/}" = bash ]; then
    _wq_rc=$_wq_tmp/bashrc
    cat >"$_wq_rc" <<'BASHRC' || exit 1
if [[ -r ~/.bashrc ]]; then source ~/.bashrc; fi
BASHRC
else
    _wq_rc=$_wq_tmp/.zshrc
    export WQ_ORIGINAL_ZDOTDIR="${ZDOTDIR-$HOME}"
    export ZDOTDIR="$_wq_tmp"
    cat >"$_wq_tmp/.zshenv" <<'ZENV' || exit 1
_wq_dot=$ZDOTDIR
ZDOTDIR=$WQ_ORIGINAL_ZDOTDIR
unset WQ_ORIGINAL_ZDOTDIR
if [[ -r $ZDOTDIR/.zshenv ]]; then source "$ZDOTDIR/.zshenv"; fi
_wq_user_dot=$ZDOTDIR
ZDOTDIR=$_wq_dot
unset _wq_dot
ZENV
    cat >"$_wq_rc" <<'ZRC' || exit 1
ZDOTDIR=$_wq_user_dot
unset _wq_user_dot
if [[ -r $ZDOTDIR/.zshrc ]]; then source "$ZDOTDIR/.zshrc"; fi
ZRC
fi
cat >>"$_wq_rc" <<'HOOKS' || exit 1
_wq_host=$(hostname 2>/dev/null || uname -n)
_wq_seen=0
_wq_prompt() {
    local rc=$? uri
    # Only use shell history, never terminal keystrokes or password prompts.
    local _wq_line
    if [[ -n ${ZSH_VERSION-} ]]; then
        _wq_line=$(builtin fc -l -1 2>/dev/null)
    else
        _wq_line=$(HISTTIMEFORMAT= builtin history 1 2>/dev/null)
    fi
    if [[ $_wq_seen == 1 && -n $_wq_line && $_wq_line != "${_wq_last-}" && ${#_wq_line} -lt 2048 ]]; then
        printf '\033]633;WqHistory;%s\007' "$(printf '%s' "$_wq_line" | LC_ALL=C od -An -v -tx1 | LC_ALL=C awk '{for(i=1;i<=NF;i++) printf "\\x%s",$i}')"
    fi
    _wq_last=$_wq_line
    if [[ $_wq_seen == 1 ]]; then printf '\033]133;D;%d\007' "$rc"; fi
    _wq_seen=1
    uri=$(printf '%s' "$PWD" | LC_ALL=C od -An -v -tx1 | LC_ALL=C awk '{for(i=1;i<=NF;i++) printf "%%%s",$i}')
    if [[ $uri == %2f* ]]; then
        printf '\033]7;file://%s/%s\007' "$_wq_host" "${uri#%2f}"
    fi
    printf '\033]133;A\007'
    return "$rc"
}
if [[ -n ${ZSH_VERSION-} ]]; then
    _wq_preexec() { printf '\033]133;C\007'; }
    precmd_functions=(_wq_prompt "${precmd_functions[@]}")
    preexec_functions=(_wq_preexec "${preexec_functions[@]}")
    PS1="${PS1}"$'%{\033]133;B\007%}'
else
    PS1="${PS1}"$'\\[\033]133;B\007\\]'
    if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
        PS0=$'\033]133;C\007'"${PS0-}"
    elif [[ -z $(trap -p DEBUG) ]]; then
        _wq_running=1
        trap 'if [[ $BASH_COMMAND == _wq_prompt ]]; then _wq_running=0; elif [[ $_wq_running == 0 ]]; then printf "\033]133;C\007"; _wq_running=1; fi' DEBUG
    fi
    if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == "declare -a "* ]]; then
        PROMPT_COMMAND=(_wq_prompt "${PROMPT_COMMAND[@]}")
    else
        PROMPT_COMMAND="_wq_prompt${PROMPT_COMMAND:+; $PROMPT_COMMAND}"
    fi
fi
HOOKS
if [ "${SHELL##*/}" = bash ]; then
    "$SHELL" --rcfile "$_wq_rc" -i
else
    "$SHELL" -i
fi
