export LC_ALL=C
found=0
read_value() {
    if [ -r "$1" ] && read -r value < "$1"; then printf '%s' "$value"; else printf '-'; fi
}
intel_samples=0
for card in /sys/class/drm/card[0-9]*; do
    node=${card##*/}
    case "${node#card}" in *[!0-9]*) continue;; esac
    dev="$card/device"
    vendor=$(read_value "$dev/vendor")
    case "$vendor" in 0x8086|0x1002) ;; *) continue;; esac
    found=1
    hw=
    for h in "$dev"/hwmon/hwmon*; do [ -d "$h" ] && { hw="$h"; break; }; done
    bus=$(readlink -f "$dev" 2>/dev/null || echo "$node")
    driver=$(readlink "$dev/driver" 2>/dev/null)
    driver_name=${driver##*/}
    busy=$(read_value "$dev/gpu_busy_percent")
    freq=$(read_value "$card/gt_cur_freq_mhz")
    [ "$freq" != - ] || freq=$(read_value "$dev/tile0/gt0/freq0/cur_freq")
    echo '@@DRM'
    printf '%s\n' "$node $vendor $(read_value "$dev/device") ${bus##*/} ${driver_name:--} $busy $(read_value "$dev/mem_info_vram_used") $(read_value "$dev/mem_info_vram_total") $(read_value "${hw:-$dev}/temp1_input") $(read_value "${hw:-$dev}/power1_average") $(read_value "${hw:-$dev}/power1_cap") $freq"
    if [ "$vendor" = 0x8086 ] && [ "$busy" = - ] && [ "$intel_samples" -lt 2 ] && command -v intel_gpu_top >/dev/null && command -v timeout >/dev/null; then
        intel_samples=$((intel_samples + 1))
        timeout -k 1 1 intel_gpu_top -J -s 300 -d "drm:/dev/dri/$node" -o - 2>/dev/null | head -c 131072
        echo
    fi
done
if command -v timeout >/dev/null && command -v npu-smi >/dev/null; then
    found=1
    echo '@@ASCEND'
    timeout 3 npu-smi info 2>/dev/null || :
    echo
fi
if ! command -v nvidia-smi >/dev/null || ! command -v timeout >/dev/null; then
    if [ "$found" = 0 ]; then echo absent; fi
    exit 0
fi
echo '@@NV'
