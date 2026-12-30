shopt -s extglob

probe() {
  case $chunk in
    *[\$\<\>]'('*'<<'* | *'`'*'<<'*) (eval "step() {"$'\n'"$chunk}") 2>/dev/null ;;
    *) eval "step() {"$'\n'"$chunk}" 2>/dev/null ;;
  esac
}

chunk=
number=0
while IFS= read -r line || [ -n "$line" ]; do
  number=$((number + 1))
  chunk+=$line$'\n'
  if probe; then
    echo "$number"
    chunk=
  fi
done
exit 0
