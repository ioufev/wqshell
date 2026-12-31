export LC_ALL=C
# Read only kernel-exported sensors. Never run SMART probes or load drivers.
count=0
for hw in /sys/class/hwmon/hwmon*; do
    [ -d "$hw" ] || continue
    read -r chip < "$hw/name" || continue
    case "$chip" in amdgpu|nouveau|i915|xe|nvidia) continue;; esac
    device=${hw##*/}
    case "$chip" in
        nvme|drivetemp)
            for block in "$hw"/device/block/* "$hw"/device/nvme*n*; do
                [ -d "$block" ] || continue
                device=${block##*/}
                break
            done;;
    esac
    for file in "$hw"/temp[0-9]*_input; do
        [ -r "$file" ] || continue
        stem=${file%_input}
        if [ -r "${stem}_fault" ] && read -r fault < "${stem}_fault" && [ "$fault" = 1 ]; then continue; fi
        read -r temp < "$file" || continue
        [ -r "${stem}_label" ] && read -r label < "${stem}_label" || label=${stem##*/}
        [ -r "${stem}_max" ] && read -r max < "${stem}_max" || max=-
        [ -r "${stem}_crit" ] && read -r crit < "${stem}_crit" || crit=-
        printf 'H\t%s\t%s\t%s\t%s\t%s\t%s\n' "$chip" "$device" "$temp" "$max" "$crit" "$label"
        count=$((count+1))
        [ "$count" -lt 256 ] || exit 0
    done
done
for zone in /sys/class/thermal/thermal_zone*; do
    [ -r "$zone/temp" ] && read -r temp < "$zone/temp" || continue
    read -r type < "$zone/type" || continue
    printf 'Z\t%s\t%s\t%s\t-\t-\t%s\n' "$type" "${zone##*/}" "$temp" "${zone##*/}"
    count=$((count+1))
    [ "$count" -lt 256 ] || exit 0
done
exit 0
