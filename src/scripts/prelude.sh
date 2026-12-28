if [ -f "$__sr_dir/options.sh" ]; then
  while IFS= read -r __sr_name; do
    unset -v "$__sr_name" 2>/dev/null
  done < <(compgen -e)
fi

. "$__sr_dir/state.sh" 2>/dev/null

if [ -n "${__sr_cwd-}" ]; then
  cd -- "$__sr_cwd" || exit 1
  OLDPWD=$__sr_oldpwd
fi

trap '{ __sr_status=$? __sr_exited=1; . "$__sr_dir/epilogue.sh"; } 2>/dev/null' EXIT

if [ -n "${__sr_err_trap-}" ]; then
  eval "$__sr_err_trap"
else
  trap '__sr_failed=1' ERR
fi

__sr_failed=0
if [ -f "$__sr_dir/options.sh" ]; then
  . "$__sr_dir/options.sh"
fi
