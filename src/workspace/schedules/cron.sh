export LC_ALL=C
umask 077
d=$(mktemp -d) || exit 1
trap 'rm -rf "$d"' EXIT
read_table() {
    if crontab -l > "$d/current" 2>"$d/error"; then return 0; fi
    case "$(cat "$d/error")" in
        "no crontab for "*|"crontab: no crontab for "*|"crontab: can't open '"*"': No such file or directory") : > "$d/current";;
        *) cat "$d/error" >&2; exit 1;;
    esac
}
