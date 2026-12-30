__sr_join() {
  (
    \builtin set +ex
    \builtin trap - ERR DEBUG
    until [[ -s $__sr_dir/job/$1 ]]; do
      \command sleep 0.05
    done
  ) 2>/dev/null
  \builtin return "$(< "$__sr_dir/job/$1")"
}

wait() {
  \builtin local IFS=' ' __sr_name __sr_code=0
  if [[ $# == 0 ]]; then
    for __sr_name in $__sr_jobs; do
      __sr_join "$__sr_name" || :
    done
    __sr_jobs=
    \builtin wait
    \builtin return 0
  fi
  if [[ $1 == -n && -n $__sr_jobs ]]; then
    while :; do
      for __sr_name in $__sr_jobs; do
        if [[ -s $__sr_dir/job/$__sr_name ]]; then
          __sr_jobs=" $__sr_jobs "
          __sr_jobs=${__sr_jobs/ $__sr_name / }
          __sr_join "$__sr_name"
          \builtin return
        fi
      done
      \command sleep 0.05
    done
  fi
  for __sr_name in "$@"; do
    if [[ -e $__sr_dir/job/$__sr_name ]]; then
      __sr_code=0
      __sr_join "$__sr_name" || __sr_code=$?
    else
      \builtin wait "$__sr_name"
      __sr_code=$?
    fi
  done
  \builtin return "$__sr_code"
}

jobs() {
  \builtin local IFS=' ' __sr_name
  if [[ ${1-} == -*p* ]]; then
    for __sr_name in $__sr_jobs; do
      [[ -s $__sr_dir/job/$__sr_name ]] || \builtin printf '%s\n' "$__sr_name"
    done
  fi
  \builtin jobs "$@"
}

disown() {
  \builtin disown "$@" 2>/dev/null || :
}
