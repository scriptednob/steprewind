if [ "$2" = replace ]; then
  while IFS= read -r __sr_name; do
    unset -v "$__sr_name" 2>/dev/null
  done < <(compgen -e)
fi

. "$1" 2>/dev/null

\builtin shopt -u expand_aliases
while IFS= \builtin read -r __sr_name; do
  \builtin unset -f "$__sr_name"
done < <(\builtin compgen -A function)

while IFS= read -r __sr_name; do
  case $__sr_name in
    __sr_* | _ | BASH | BASHOPTS | BASHPID | BASH_* | COLUMNS | COMP_* | DIRSTACK | EPOCH* | EUID | \
      FUNCNAME | GROUPS | HISTCMD | LINENO | LINES | OLDPWD | PIPESTATUS | PPID | RANDOM | SECONDS | \
      SHELLOPTS | SHLVL | SRANDOM | UID) ;;
    *)
      printf '%s\0' "$__sr_name"
      declare -p "$__sr_name" 2>/dev/null
      printf '\0'
      ;;
  esac
done < <(compgen -v)
exit 0
