set +o >| "$__sr_dir/options.sh"
trap -p EXIT >| "$__sr_dir/exit_trap"
trap -p ERR >| "$__sr_dir/err_trap"
set +euxC
trap - ERR DEBUG

if [ "$__sr_exited" = 0 ]; then
  __sr_trap=$(< "$__sr_dir/exit_trap")
  case $__sr_trap in
    *__sr_exited=1*) ;;
    *) __sr_exit_trap=$__sr_trap ;;
  esac
fi

__sr_trap=$(< "$__sr_dir/err_trap")
case $__sr_trap in
  *__sr_failed=1*) __sr_err_trap= ;;
  '') __sr_err_trap= ;;
  *)
    __sr_err_trap=$__sr_trap
    __sr_failed=1
    ;;
esac

{
  shopt -p
  umask -p
  while IFS= read -r __sr_name; do
    case $__sr_name in
      __sr_* | _ | BASH | BASHOPTS | BASHPID | BASH_* | COMP_* | DIRSTACK | EPOCH* | EUID | \
        FUNCNAME | GROUPS | HISTCMD | LINENO | PIPESTATUS | PPID | RANDOM | SHELLOPTS | SRANDOM | UID) ;;
      *) declare -p "$__sr_name" ;;
    esac
  done < <(compgen -v)
  declare -f
  export -f -p
  trap -p HUP INT QUIT TERM
  printf '__sr_exit_trap=%q\n' "${__sr_exit_trap-}"
  printf '__sr_err_trap=%q\n' "$__sr_err_trap"
  printf '__sr_cwd=%q\n' "$PWD"
  printf '__sr_oldpwd=%q\n' "${OLDPWD-}"
  printf 'set --'
  if [ $# -gt 0 ]; then
    printf ' %q' "$@"
  fi
  printf '\n'
} >| "$__sr_dir/state.sh"

echo "$__sr_status $__sr_failed $__sr_exited" >| "$__sr_dir/result"
trap - EXIT
exit "$__sr_status"
