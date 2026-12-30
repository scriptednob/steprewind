if [[ -f $__sr_dir/options.sh ]]; then
  builtin compgen -e >| "$__sr_dir/names"
  while IFS= builtin read -r __sr_name; do
    builtin unset -v "$__sr_name" 2>/dev/null
  done < "$__sr_dir/names"
fi

builtin . "$__sr_dir/state.sh" 2>/dev/null

if [[ -n ${__sr_cwd-} ]]; then
  \builtin cd -- "$__sr_cwd" || \builtin exit 1
  OLDPWD=$__sr_oldpwd
fi

\builtin trap '{ __sr_status=$? __sr_exited=1; \builtin . "$__sr_dir/epilogue.sh"; } 2>/dev/null' EXIT

if [[ -n ${__sr_err_trap-} ]]; then
  \builtin eval "$__sr_err_trap"
else
  \builtin trap '__sr_failed=1' ERR
fi

if [[ -n ${__sr_jobs-} ]]; then
  \builtin . "$__sr_dir/jobs.sh"
fi

__sr_index=0
if [[ ${BASH_VERSINFO[0]} == 3 ]]; then
  : &
  \builtin wait $!
  __sr_index=$!
fi
__sr_job=([__sr_index]="${__sr_last_job-}")

\builtin . "$__sr_dir/exec.sh"

__sr_failed=0
if [[ -f $__sr_dir/options.sh ]]; then
  \builtin . "$__sr_dir/options.sh" 2>/dev/null
fi
