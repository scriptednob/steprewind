shopt -s extglob

chunk=
number=0
while IFS= read -r line || [ -n "$line" ]; do
  number=$((number + 1))
  chunk+=$line$'\n'
  if eval "probe() {"$'\n'"$chunk}" 2>/dev/null; then
    echo "$number"
    chunk=
  fi
done
exit 0
