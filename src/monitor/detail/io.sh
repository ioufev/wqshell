export LC_ALL=C
[ -r /proc/diskstats ] && [ -r /proc/uptime ] && command -v awk >/dev/null || exit 1
# Only whole devices with no underlying block device. Counting partitions,
# md or device-mapper as well would count the same transfer more than once.
{
    for dev in /sys/block/*; do
        [ -d "$dev" ] || continue
        case ${dev##*/} in loop*|ram*|zram*|fd[0-9]*|sr[0-9]*) continue;; esac
        set -- "$dev"/slaves/*
        [ -e "$1" ] || printf '%s\n' "${dev##*/}"
    done
} | awk 'BEGIN {
    getline up < "/proc/uptime"; split(up,t," "); print "T",t[1]
}
FILENAME=="-" { physical[$1]=1; next }
NF>=14 && ($3 in physical) {
    print "D",$3,$6,$10,$4,$8,$13
}' - /proc/diskstats || exit 1
# Read all accessible counters in one awk process. Do not request root.
printf '%s\n' /proc/[0-9]*/io | awk '
NR>16384 {limited=1;exit}
{
    split($0,p,"/"); pid=p[3]
    r=w=""
    while ((getline line < $0)>0) {
        split(line,a," ")
        if(a[1]=="read_bytes:") r=a[2]
        if(a[1]=="write_bytes:") w=a[2]
    }
    close($0)
    path="/proc/" pid "/stat"
    ok=(getline line < path);close(path)
    if(ok<=0)next
    if(r=="" || w==""){missing++;next}
    name=line;sub(/^[0-9]+ \(/,"",name);sub(/\) [^)]*$/,"",name)
    gsub(/[[:cntrl:]]/," ",name)
    sub(/^.*\) /,"",line)
    if(split(line,a," ")<20 || a[20]!~/^[0-9]+$/)next
    print "P",pid,a[20],r,w,name
}
END {print "M",missing+0,limited+0}'
