# Only for an SSH-local Docker endpoint. Require the exact cgroup identity.
case "$pid" in ''|*[!0-9]*|0) exit 0;; esac
set -f
while IFS=: read -r hierarchy controllers path; do
  case "$path" in *'/../'*|*'/..'|*'//'*) continue;; /*) ;; *) continue;; esac
  case "$path" in */docker/"$id"|*/docker-"$id".scope) ;; *) continue;; esac
  root=/sys/fs/cgroup
  case ",$controllers," in
    ,,)
      d="$root$path"
      awk '$1=="file"{print "cache",$2}' "$d/memory.stat"
      awk '{print "swap",$1}' "$d/memory.swap.current"
      awk '$1=="oom_kill"{print $1,$2}' "$d/memory.events"
      awk '$1=="nr_throttled" || $1=="throttled_usec"{print $1,$2}' "$d/cpu.stat"
      ;;
    *,memory,*)
      d="$root/memory$path"
      awk '$1=="cache"{print "cache",$2}' "$d/memory.stat"
      awk 'NR==1{mem=$1;next} $1>=mem{print "swap",$1-mem}' "$d/memory.usage_in_bytes" "$d/memory.memsw.usage_in_bytes"
      awk '$1=="oom_kill"{print $1,$2}' "$d/memory.oom_control"
      ;;
    *,cpu,*)
      for dir in cpu cpu,cpuacct cpuacct,cpu; do
        d="$root/$dir$path"
        [ -r "$d/cpu.stat" ] || continue
        awk '$1=="nr_throttled"{print $1,$2} $1=="throttled_time"{printf "throttled_usec %.0f\n",$2/1000}' "$d/cpu.stat"
        break
      done;;
  esac
done < "/proc/$pid/cgroup"
exit 0
