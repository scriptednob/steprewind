\builtin set +o >| "$__sr_dir/options.sh"
\builtin shopt -p expand_aliases >> "$__sr_dir/options.sh" || \builtin :
\builtin trap -p EXIT >| "$__sr_dir/exit_trap"
\builtin trap -p ERR >| "$__sr_dir/err_trap"
\builtin set +euxC
\builtin trap - ERR DEBUG RETURN
if [[ -n ${__sr_jobs-} ]]; then
  \builtin unset -f __sr_join wait jobs disown
fi
{
  \builtin declare -f
  \builtin export -f -p
} >| "$__sr_dir/functions.sh"
\builtin alias -p >| "$__sr_dir/aliases.sh"
\builtin shopt -p >| "$__sr_dir/shopts.sh"
\builtin shopt -u expand_aliases
\builtin compgen -A function >| "$__sr_dir/names"
__sr_ifs=$IFS
while IFS= \builtin read -r __sr_name; do
  \builtin unset -f "$__sr_name"
done < "$__sr_dir/names"

jobs -p >| "$__sr_dir/names"
__sr_new=$(< "$__sr_dir/names")
IFS=$' \t\n'
for __sr_name in $__sr_new; do
  : >| "$__sr_dir/job/$__sr_name"
  __sr_jobs+="${__sr_jobs:+ }$__sr_name"
done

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

__sr_pipefail=0
case $(< "$__sr_dir/options.sh") in
  *'set -o pipefail'*) __sr_pipefail=1 ;;
esac
__sr_start=
__sr_code=0
__sr_rest=${__sr_pipe-}
while [ -n "$__sr_rest" ]; do
  __sr_name=${__sr_rest%% *}
  __sr_rest=${__sr_rest#"$__sr_name"}
  __sr_rest=${__sr_rest# }
  __sr_start+="${__sr_start:+ | }(exit $__sr_name)"
  if [ "$__sr_pipefail" = 0 ] || [ "$__sr_name" != 0 ]; then
    __sr_code=$__sr_name
  fi
done
if [ "$__sr_code" != "$__sr_status" ]; then
  __sr_start="(exit $__sr_status)"
fi
if [ "$__sr_pipefail" = 1 ] && [ "$__sr_status" = 0 ]; then
  __sr_start=
fi
case $__sr_status$__sr_start in
  '0(exit 0)' | 0) __sr_start= ;;
  '0('*) __sr_start+=' &&' ;;
  *) __sr_start+=' ||' ;;
esac
if [ "${#__sr_last}" -gt 1000 ]; then
  __sr_last=
fi
case $(< "$__sr_dir/options.sh") in
  *'set -o xtrace'*) ;;
  *) printf -v __sr_start ': %q; %s' "${__sr_last-}" "$__sr_start" ;;
esac

IFS=$__sr_ifs
compgen -v >| "$__sr_dir/names"
declare -p >| "$__sr_dir/declared"
{
  printf '%s\n' "$(< "$__sr_dir/shopts.sh")"
  umask -p
  while IFS= read -r __sr_name; do
    case $__sr_name in
      BASH_REMATCH)
        declare -p BASH_REMATCH >| "$__sr_dir/match"
        case $(< "$__sr_dir/match") in
          'declare -a '*) declare -p BASH_REMATCH ;;
        esac
        ;;
      __sr_* | _ | BASH | BASHOPTS | BASHPID | BASH_* | COMP_* | DIRSTACK | EPOCH* | EUID | \
        FUNCNAME | GROUPS | HISTCMD | LINENO | PIPESTATUS | PPID | RANDOM | SHELLOPTS | SRANDOM | UID) ;;
      *) declare -p "$__sr_name" ;;
    esac
  done < "$__sr_dir/names"
  while IFS= read -r __sr_line; do
    case $__sr_line in
      *=*) ;;
      'declare -'*)
        __sr_name=${__sr_line##* }
        case $__sr_name in
          *[!a-zA-Z0-9_]* | __sr_* | BASH_* | FUNCNAME) ;;
          *)
            if [ -z "${!__sr_name+x}" ] && declare -p "$__sr_name" > /dev/null; then
              printf '%s\n' "$__sr_line"
            fi
            ;;
        esac
        ;;
    esac
  done < "$__sr_dir/declared"
  printf '%s\n' "$(< "$__sr_dir/functions.sh")"
  for __sr_name in HUP INT QUIT TERM USR1 USR2 PIPE ALRM CHLD CONT TSTP TTIN TTOU WINCH; do
    trap -p "$__sr_name"
  done
  printf '__sr_exit_trap=%q\n' "${__sr_exit_trap-}"
  printf '__sr_err_trap=%q\n' "$__sr_err_trap"
  printf '__sr_pid=%q\n' "${__sr_pid:-$$}"
  printf '__sr_jobs=%q\n' "${__sr_jobs-}"
  printf '__sr_last_job=%q\n' "${__sr_job[${!:-0}]:-${!:-}}"
  printf '__sr_cwd=%q\n' "$PWD"
  printf '__sr_oldpwd=%q\n' "${OLDPWD-}"
  printf 'set --'
  if [ $# -gt 0 ]; then
    printf ' %q' "$@"
  fi
  printf '\n'
  printf '%s\n' "$(< "$__sr_dir/aliases.sh")"
} >| "$__sr_dir/state.sh"

printf '%s' "$__sr_start" >| "$__sr_dir/start"
echo "$__sr_status $__sr_failed $__sr_exited" >| "$__sr_dir/result"
trap - EXIT
if [ -n "$__sr_new" ]; then
  exec < /dev/null > /dev/null 2>&1
  for ((__sr_index = 3; __sr_index < 64; __sr_index++)); do
    eval "exec $__sr_index>&-"
  done
  trap '' INT
  : >| "$__sr_dir/lingering"
  IFS=$' \t\n'
  for __sr_name in $__sr_new; do
    wait "$__sr_name"
    echo $? >| "$__sr_dir/job/$__sr_name"
  done
fi
exit "$__sr_status"
