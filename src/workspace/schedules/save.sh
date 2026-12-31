cat > "$d/data" || exit 1
[ "$(wc -c < "$d/data")" -eq "$length" ] || exit 1
if [ "$offset" -eq 0 ]; then
    : > "$d/base"
else
    head -c "$offset" "$d/data" > "$d/base" || exit 1
fi
tail -c "+$((offset+1))" "$d/data" > "$d/new" || exit 1
[ "$(wc -c < "$d/new")" -eq "$((length-offset))" ] || exit 1
read_table
cmp -s "$d/current" "$d/base" || { echo WQ_CRON_CHANGED >&2; exit 1; }
crontab "$d/new"
