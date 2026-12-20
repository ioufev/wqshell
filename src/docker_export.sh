# Arguments: output path, private staging directory, conflict message, docker command...
set -eu
umask 077
dest=$1
work=$2
archive="$work/${dest##*/}"
conflict=$3
shift 3
if [ -e "$dest" ] || [ -L "$dest" ]; then
    echo "$conflict" >&2
    exit 1
fi
mkdir "$work"
pid=
cleanup() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || :
        wait "$pid" 2>/dev/null || :
    fi
    rm -f "$archive"
    rmdir "$work/running" 2>/dev/null || :
    rmdir "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM PIPE
mkdir "$work/running"
echo ready
"$@" > "$archive" &
pid=$!
while kill -0 "$pid" 2>/dev/null; do
    if [ ! -d "$work/running" ]; then
        echo stopped
        exit 0
    fi
    sleep 1
done
status=0
wait "$pid" || status=$?
pid=
# Claim publication atomically against the stop action.
if ! rmdir "$work/running" 2>/dev/null; then
    echo stopped
    exit 0
fi
[ "$status" = 0 ] || exit "$status"
[ -s "$archive" ] || { echo 'Empty Docker archive' >&2; exit 1; }
ln "$archive" "${dest%/*}/"
echo saved
