base=/sys/class/power_supply/battery
for name in capacity temp status health voltage_now current_now current_avg charge_counter charge_full charge_full_design energy_full energy_full_design cycle_count technology; do
    path="$base/$name"
    if [ -r "$path" ]; then
        value=; read -r value 2>/dev/null < "$path"
        [ -n "$value" ] && echo "$name=$value"
    fi
done
for item in     "standard:$base/charge_control_end_threshold"     "samsung:$base/batt_full_capacity"; do
    driver=${item%%:*}
    path=${item#*:}
    if [ -r "$path" ]; then
        value=; read -r value 2>/dev/null < "$path"
        [ -n "$value" ] && echo "limit_$driver=$value"
    fi
done
power_source_seen=false
power_source_online=false
for item in     "PLUGGED_USB:/sys/class/power_supply/usb/online"     "PLUGGED_AC:/sys/class/power_supply/ac/online"     "PLUGGED_WIRELESS:/sys/class/power_supply/wireless/online"; do
    source_name=${item%%:*}
    path=${item#*:}
    if [ -r "$path" ]; then
        power_source_seen=true
        value=; read -r value 2>/dev/null < "$path"
        if [ "$value" = 1 ]; then
            echo "plugged=$source_name"
            power_source_online=true
            break
        fi
    fi
done
if [ "$power_source_seen" = true ] && [ "$power_source_online" = false ]; then
    echo 'plugged=UNPLUGGED'
fi
for item in usb ac wireless; do
    if [ "$(cat /sys/class/power_supply/$item/present 2>/dev/null)" = 1 ]; then
        echo 'charger_present=1'
        break
    fi
done
acc_config=/data/adb/vr25/acc-data/config.txt
if [ -r "$acc_config" ] && pgrep -f '[a]ccd' >/dev/null 2>&1; then
    while read -r line; do
        case "$line" in
            'capacity=('*)
                line=${line#"capacity=("}
                echo "acc_capacity=${line%%")"*}"
                break
                ;;
        esac
    done < "$acc_config"
fi