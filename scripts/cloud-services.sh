#!/data/data/com.termux/files/usr/bin/bash

set -u

PROJECT_DIR="${CLOUD_PROJECT_DIR:-$HOME/projects/cloud-in-buzunar}"
DATA_DIR="${CLOUD_DATA_DIR:-$HOME/cloud-in-buzunar-data}"
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT_PATH="$SCRIPT_DIR/$(basename -- "${BASH_SOURCE[0]}")"
LOG_DIR="$DATA_DIR/logs"
RUNTIME_DIR="$DATA_DIR/runtime"
CONFIG_FILE="$DATA_DIR/autostart.conf"
PYTHON="$PROJECT_DIR/.venv/bin/python"
GUNICORN="$PROJECT_DIR/.venv/bin/gunicorn"
RUST_BIN="$PROJECT_DIR/server/target/release/cloud-server"
RUST_PID_FILE="$RUNTIME_DIR/cloud-server.pid"
WATCHDOG_PID_FILE="$RUNTIME_DIR/cloud-watchdog.pid"
WATCHDOG_HEARTBEAT_FILE="$RUNTIME_DIR/cloud-watchdog-heartbeat"
WATCHDOG_SAMPLE_FILE="$RUNTIME_DIR/cloud-watchdog-last-sample"
RUST_AGENT_HEARTBEAT_FILE="$RUNTIME_DIR/rust-agent.heartbeat"
SERVICE_LOG="$LOG_DIR/cloud-services.log"
WATCHDOG_LOG="$LOG_DIR/cloud-watchdog.log"
BACKUP_LOG="$LOG_DIR/backup.log"
THERMAL_LOG="$LOG_DIR/thermal-guardian.log"
WEB_WATCHER_LOG="$LOG_DIR/web-watchers.log"
AI_IDLE_LOG="$LOG_DIR/ai-idle.log"
THERMAL_SUSPENDED_DIR="$RUNTIME_DIR/thermal-suspended"
HTTPS_MANAGER="$PROJECT_DIR/scripts/cloud-https.sh"
VAULTWARDEN_MANAGER="$PROJECT_DIR/scripts/cloud-vaultwarden.sh"
ADGUARDHOME_MANAGER="$PROJECT_DIR/scripts/cloud-adguardhome.sh"

START_SSHD=true
START_WEB=true
START_ARIA2=true
START_TRANSMISSION=true
START_AI=false
START_HTTPS=false
START_VAULTWARDEN=false
START_ADGUARDHOME=false
BACKUP_ENABLED=true
BACKUP_KEEP=3
BACKUP_INTERVAL_HOURS=24
WATCHDOG_INTERVAL_SECONDS=60
THERMAL_CHECK_TIMEOUT_SECONDS=45
RUST_AGENT=true
# Etapa 8g: false = fără Gunicorn și fără mediul Python; serverul Rust răspunde singur.
PYTHON_API=true
RUST_AGENT_STALE_SECONDS=150

mkdir -p "$LOG_DIR" "$RUNTIME_DIR"


load_config() {
    if [ -f "$CONFIG_FILE" ]; then
        # This file is owned and editable only by the Termux user.
        # shellcheck source=/dev/null
        source "$CONFIG_FILE"
    fi
}


load_config


log_message() {
    local level="$1"
    shift
    local line
    line="$(date '+%Y-%m-%d %H:%M:%S') [$level] $*"
    printf '%s\n' "$line" >> "$SERVICE_LOG"
    printf '%s\n' "$line"
}


command_exists() {
    command -v "$1" >/dev/null 2>&1
}


process_matches() {
    pgrep -f "$1" >/dev/null 2>&1
}


terminate_child_processes() {
    local parent_id="$1"
    local child_id

    for child_id in $(pgrep -P "$parent_id" 2>/dev/null || true); do
        terminate_child_processes "$child_id"
        kill "$child_id" 2>/dev/null || true
    done
}


port_responds() {
    local port="$1"

    if ! command_exists curl; then
        return 1
    fi

    curl \
        --silent \
        --show-error \
        --max-time 3 \
        --output /dev/null \
        "http://127.0.0.1:$port/" \
        >/dev/null 2>&1
}


web_is_healthy() {
    command_exists curl && curl \
        --noproxy '*' \
        --silent \
        --fail \
        --max-time 5 \
        --output /dev/null \
        "http://127.0.0.1:8080/api/health"
}

python_api() {
    [ "$PYTHON_API" != false ]
}

rust_enabled() {
    # Fără Python nu mai există alt server, deci nici ce alege proxy-ul.
    [ "$START_WEB" = true ] && { ! python_api || grep -qs '^RUST_SERVER=true$' "$DATA_DIR/caddy/proxy.conf"; }
}

rust_is_healthy() {
    curl --noproxy '*' -fsS --max-time 3 http://127.0.0.1:8082/api/live 2>/dev/null \
        | grep -q '"runtime":"rust"'
}

rust_pid() {
    local pid executable
    pid="$(cat "$RUST_PID_FILE" 2>/dev/null)" || return 1
    [[ "$pid" =~ ^[1-9][0-9]+$ ]] || return 1
    IFS= read -r -d '' executable < "/proc/$pid/cmdline" || return 1
    [ "$executable" = "$RUST_BIN" ] || return 1
    printf '%s\n' "$pid"
}

start_rust() {
    local pid attempt
    rust_is_healthy && return 0
    if [ ! -x "$RUST_BIN" ]; then
        log_message ERROR "Lipsește serverul Rust. API-ul Python rămâne disponibil."
        return 1
    fi
    cd "$PROJECT_DIR" || return 1
    if pid="$(rust_pid)"; then
        kill "$pid" || return 1
        sleep 1
    fi
    local standalone=false
    python_api || standalone=true
    nohup env CLOUD_DATA_DIR="$DATA_DIR" CLOUD_RUST_PORT=8082 CLOUD_API_PORT=8080 \
        CLOUD_RUST_AGENT="$RUST_AGENT" CLOUD_RUST_STANDALONE="$standalone" \
        CLOUD_HONEYPOT="${HONEYPOT:-true}" CLOUD_HONEYPOT_PORTS="${HONEYPOT_PORTS-2222,2323}" \
        "$RUST_BIN" </dev/null >> "$LOG_DIR/cloud-server.log" 2>&1 &
    pid=$!
    printf '%s\n' "$pid" > "$RUST_PID_FILE"
    for attempt in 1 2 3 4 5; do
        kill -0 "$pid" 2>/dev/null || break
        if rust_is_healthy; then
            log_message INFO "Serverul Rust a pornit."
            return 0
        fi
        sleep 1
    done
    log_message ERROR "Verifică $LOG_DIR/cloud-server.log."
    return 1
}


ai_is_healthy() {
    command_exists curl && curl \
        --silent \
        --fail \
        --max-time 5 \
        --output /dev/null \
        "http://127.0.0.1:8081/health"
}


https_is_healthy() {
    [ -x "$HTTPS_MANAGER" ] \
        && "$HTTPS_MANAGER" status >/dev/null 2>&1
}


vaultwarden_is_healthy() {
    [ -x "$VAULTWARDEN_MANAGER" ] \
        && "$VAULTWARDEN_MANAGER" status >/dev/null 2>&1
}


adguardhome_is_healthy() {
    [ -x "$ADGUARDHOME_MANAGER" ] \
        && "$ADGUARDHOME_MANAGER" status >/dev/null 2>&1
}


thermal_service_is_suspended() {
    [ -f "$THERMAL_SUSPENDED_DIR/$1" ]
}


run_thermal_guardian_check() {
    # Fără Python, agentul Rust e singura sursă: dacă nu răspunde, se repornește serverul.
    if ! python_api || [ ! -x "$PYTHON" ]; then
        rust_enabled && start_rust >/dev/null 2>&1
        return 1
    fi

    cd "$PROJECT_DIR" || return 1

    local -a command=("$PYTHON" -m app.thermal_guardian check)

    if command_exists timeout; then
        command=(timeout "${THERMAL_CHECK_TIMEOUT_SECONDS:-45}" "${command[@]}")
    fi

    if "${command[@]}" >> "$THERMAL_LOG" 2>&1; then
        printf '%s\n' "$(date +%s)" > "$WATCHDOG_SAMPLE_FILE"
        chmod 600 "$WATCHDOG_SAMPLE_FILE"
        return 0
    fi

    log_message WARN \
        "Verificarea termică și salvarea istoricului au eșuat; vezi $THERMAL_LOG."
    return 1
}


# Agentul din serverul Rust face verificarea termică, istoricul și alertele.
# Python rămâne rezerva: rulează doar dacă agentul nu a raportat recent.
# Modelul AI e gestionat de serverul Rust (etapa 8c); Python rămâne rezervă dacă binarul lipsește.
ai_runtime() {
    if [ -x "$RUST_BIN" ]; then
        (cd "$PROJECT_DIR" && "$RUST_BIN" ai "$@")
    else
        (cd "$PROJECT_DIR" && "$PYTHON" -m app.ai_runtime "$@")
    fi
}

rust_agent_is_fresh() {
    local stamp now

    [ "$RUST_AGENT" = true ] && rust_enabled || return 1
    stamp="$(cat "$RUST_AGENT_HEARTBEAT_FILE" 2>/dev/null)" || return 1
    [[ "$stamp" =~ ^[0-9]+$ ]] || return 1
    now="$(date +%s)"
    [ $((now - stamp)) -le "${RUST_AGENT_STALE_SECONDS:-150}" ]
}


run_ai_idle_check() {
    [ -x "$RUST_BIN" ] || [ -x "$PYTHON" ] || return 1
    # Fără llama-server nu este nimic de oprit; evită pornirea Python la fiecare minut.
    process_matches 'llama-server.*--port 8081' || return 0
    cd "$PROJECT_DIR" || return 1
    ai_runtime idle-check >> "$AI_IDLE_LOG" 2>&1
}


validated_watchdog_interval() {
    local configured="${WATCHDOG_INTERVAL_SECONDS:-60}"

    case "$configured" in
        ''|*[!0-9]*)
            printf '60\n'
            return
            ;;
    esac

    if [ "$configured" -lt 15 ] || [ "$configured" -gt 3600 ]; then
        printf '60\n'
    else
        printf '%s\n' "$configured"
    fi
}


write_watchdog_heartbeat() {
    local temporary_file="$WATCHDOG_HEARTBEAT_FILE.$$"

    printf '%s\n' "$(date +%s)" > "$temporary_file"
    chmod 600 "$temporary_file"
    mv -f "$temporary_file" "$WATCHDOG_HEARTBEAT_FILE"
}


start_sshd() {
    [ "$START_SSHD" = true ] || return 0

    if process_matches '(^|/)sshd( |$)'; then
        return 0
    fi

    if ! command_exists sshd; then
        log_message WARN "sshd nu este instalat."
        return 1
    fi

    sshd
    log_message INFO "sshd a fost pornit."
}


start_web() {
    [ "$START_WEB" = true ] || return 0

    # Fără API-ul Python: Gunicorn nu pornește (și se oprește dacă mai rulează).
    if ! python_api; then
        if process_matches "$PROJECT_DIR/.venv/bin/gunicorn.*app.main:app"; then
            stop_matching_processes "$PROJECT_DIR/.venv/bin/gunicorn.*app.main:app"
            log_message INFO "Gunicorn a fost oprit: serverul Rust răspunde singur."
        fi
        return 0
    fi

    if process_matches "$PROJECT_DIR/.venv/bin/gunicorn.*app.main:app" \
        && web_is_healthy; then
        return 0
    fi

    if process_matches "$PROJECT_DIR/.venv/bin/gunicorn.*app.main:app"; then
        stop_matching_processes \
            "$PROJECT_DIR/.venv/bin/gunicorn.*app.main:app"
        sleep 2
    fi

    if [ ! -x "$GUNICORN" ] || [ ! -x "$PYTHON" ]; then
        log_message ERROR "Mediul virtual sau Gunicorn lipsește."
        return 1
    fi

    cd "$PROJECT_DIR" || return 1

    local bind="0.0.0.0:8080"
    if rust_enabled; then bind="127.0.0.1:8080"; fi
    nohup "$GUNICORN" \
        --chdir "$PROJECT_DIR" \
        --bind "$bind" \
        --workers 1 \
        --threads 4 \
        --timeout 900 \
        --access-logfile "$LOG_DIR/gunicorn-access.log" \
        --access-logformat '%(h)s %(s)s %(L)s' \
        --error-logfile "$LOG_DIR/gunicorn-error.log" \
        app.main:app \
        >/dev/null 2>&1 &

    local attempt

    for attempt in 1 2 3 4 5 6 7 8 9 10; do
        if web_is_healthy; then
            log_message INFO "Serverul web a fost pornit."
            return 0
        fi

        sleep 1
    done

    log_message ERROR "Serverul web nu a devenit disponibil."
    return 1
}


start_aria2() {
    [ "$START_ARIA2" = true ] || return 0

    if process_matches '(^|/)aria2c( |$)' && port_responds 6800; then
        return 0
    fi

    if process_matches '(^|/)aria2c( |$)'; then
        stop_matching_processes '(^|/)aria2c( |$)'
        sleep 1
    fi

    local config_file="$DATA_DIR/aria2/aria2.conf"
    local secret_file="$DATA_DIR/aria2/rpc-secret"

    if ! command_exists aria2c; then
        log_message WARN "aria2c nu este instalat."
        return 1
    fi

    if [ ! -r "$config_file" ] || [ ! -r "$secret_file" ]; then
        log_message WARN "Configurația sau secretul aria2 lipsește."
        return 1
    fi

    local rpc_secret
    rpc_secret="$(tr -d '\r\n' < "$secret_file")"

    aria2c \
        --conf-path="$config_file" \
        --rpc-secret="$rpc_secret" \
        --daemon=true \
        >/dev/null 2>&1
    unset rpc_secret
    sleep 1

    if port_responds 6800; then
        log_message INFO "aria2 a fost pornit."
        return 0
    fi

    log_message ERROR "aria2 nu a devenit disponibil."
    return 1
}


stop_aria2() {
    if ! process_matches '(^|/)aria2c( |$)'; then
        log_message INFO "aria2 este deja oprit."
        return 0
    fi

    stop_matching_processes '(^|/)aria2c( |$)'

    local attempt

    for attempt in 1 2 3 4 5; do
        if ! process_matches '(^|/)aria2c( |$)'; then
            log_message INFO "aria2 a fost oprit intenționat."
            return 0
        fi

        sleep 1
    done

    log_message ERROR "aria2 nu s-a oprit în timpul alocat."
    return 1
}


start_transmission() {
    [ "$START_TRANSMISSION" = true ] || return 0

    if process_matches '(^|/)transmission-daemon( |$)' \
        && port_responds 9091; then
        return 0
    fi

    if process_matches '(^|/)transmission-daemon( |$)'; then
        stop_matching_processes '(^|/)transmission-daemon( |$)'
        sleep 2
    fi

    if ! command_exists transmission-daemon; then
        log_message WARN "Transmission nu este instalat."
        return 1
    fi

    local config_dir="$DATA_DIR/transmission"
    local download_dir="$DATA_DIR/downloads/transmission"
    mkdir -p "$config_dir" "$download_dir"

    transmission-daemon \
        --config-dir "$config_dir" \
        --download-dir "$download_dir" \
        --rpc-bind-address 127.0.0.1 \
        --port 9091 \
        >> "$LOG_DIR/transmission.log" 2>&1
    sleep 2

    if port_responds 9091; then
        log_message INFO "Transmission a fost pornit."
        return 0
    fi

    log_message ERROR "Transmission nu a devenit disponibil."
    return 1
}


stop_transmission() {
    if ! process_matches '(^|/)transmission-daemon( |$)'; then
        log_message INFO "Transmission este deja oprit."
        return 0
    fi

    stop_matching_processes '(^|/)transmission-daemon( |$)'

    local attempt

    for attempt in 1 2 3 4 5; do
        if ! process_matches '(^|/)transmission-daemon( |$)'; then
            log_message INFO "Transmission a fost oprit intenționat."
            return 0
        fi

        sleep 1
    done

    log_message ERROR "Transmission nu s-a oprit în timpul alocat."
    return 1
}


start_ai() {
    [ "$START_AI" = true ] || return 0

    if ai_is_healthy; then
        return 0
    fi

    if [ ! -x "$RUST_BIN" ] && [ ! -x "$PYTHON" ]; then
        log_message ERROR "Lipsesc atât serverul Rust, cât și Python."
        return 1
    fi

    cd "$PROJECT_DIR" || return 1

    if ai_runtime start >> "$LOG_DIR/ai-autostart.log" 2>&1; then
        log_message INFO "AI-ul local a fost pornit."
        return 0
    fi

    log_message ERROR "AI-ul local nu a putut fi pornit."
    return 1
}


stop_ai() {
    if [ ! -x "$RUST_BIN" ] && [ ! -x "$PYTHON" ]; then
        log_message ERROR "Lipsesc atât serverul Rust, cât și Python."
        return 1
    fi

    cd "$PROJECT_DIR" || return 1

    if ai_runtime stop >> "$LOG_DIR/ai-autostart.log" 2>&1; then
        log_message INFO "AI-ul local a fost oprit intenționat."
        return 0
    fi

    log_message ERROR "AI-ul local nu a putut fi oprit."
    return 1
}


start_https() {
    [ "$START_HTTPS" = true ] || return 0

    if https_is_healthy; then
        return 0
    fi

    if [ ! -x "$HTTPS_MANAGER" ]; then
        log_message WARN "Managerul HTTPS lipsește."
        return 1
    fi

    if "$HTTPS_MANAGER" start >> "$LOG_DIR/https-autostart.log" 2>&1; then
        log_message INFO "Proxy-ul HTTPS a fost pornit."
        return 0
    fi

    log_message ERROR "Proxy-ul HTTPS nu a putut fi pornit."
    return 1
}


stop_https() {
    if [ ! -x "$HTTPS_MANAGER" ]; then
        log_message WARN "Managerul HTTPS lipsește."
        return 1
    fi

    if "$HTTPS_MANAGER" stop >> "$LOG_DIR/https-autostart.log" 2>&1; then
        log_message INFO "Proxy-ul HTTPS a fost oprit intenționat."
        return 0
    fi

    log_message ERROR "Proxy-ul HTTPS nu a putut fi oprit."
    return 1
}


start_vaultwarden() {
    [ "$START_VAULTWARDEN" = true ] || return 0
    vaultwarden_is_healthy && return 0
    if [ ! -x "$VAULTWARDEN_MANAGER" ]; then
        log_message WARN "Managerul Vaultwarden lipsește."
        return 1
    fi
    if "$VAULTWARDEN_MANAGER" start >> "$LOG_DIR/vaultwarden-autostart.log" 2>&1; then
        log_message INFO "Vaultwarden a fost pornit."
        return 0
    fi
    log_message ERROR "Vaultwarden nu a putut fi pornit."
    return 1
}


stop_vaultwarden() {
    [ -x "$VAULTWARDEN_MANAGER" ] || return 0
    "$VAULTWARDEN_MANAGER" stop >> "$LOG_DIR/vaultwarden-autostart.log" 2>&1
}


start_adguardhome() {
    [ "$START_ADGUARDHOME" = true ] || return 0
    adguardhome_is_healthy && return 0
    if [ ! -x "$ADGUARDHOME_MANAGER" ]; then
        log_message WARN "Managerul AdGuard Home lipsește."
        return 1
    fi
    if "$ADGUARDHOME_MANAGER" start >> "$LOG_DIR/adguardhome-autostart.log" 2>&1; then
        log_message INFO "AdGuard Home a fost pornit."
        return 0
    fi
    log_message ERROR "AdGuard Home nu a putut fi pornit."
    return 1
}


stop_adguardhome() {
    [ -x "$ADGUARDHOME_MANAGER" ] || return 0
    "$ADGUARDHOME_MANAGER" stop >> "$LOG_DIR/adguardhome-autostart.log" 2>&1
}


start_all() {
    start_sshd || true
    start_web || true
    if rust_enabled; then start_rust || true; fi
    start_aria2 || true
    start_transmission || true
    start_ai || true
    start_vaultwarden || true
    start_adguardhome || true
    start_https || true
}


stop_matching_processes() {
    local pattern="$1"
    local process_id

    while read -r process_id; do
        [ -n "$process_id" ] && kill "$process_id" 2>/dev/null || true
    done < <(pgrep -f "$pattern" 2>/dev/null || true)
}


restart_web() {
    stop_matching_processes \
        "$PROJECT_DIR/.venv/bin/gunicorn.*app.main:app"
    sleep 2
    start_web
}


restart_aria2() {
    stop_matching_processes '(^|/)aria2c( |$)'
    sleep 1
    start_aria2
}


restart_transmission() {
    stop_matching_processes '(^|/)transmission-daemon( |$)'
    sleep 2
    start_transmission
}


restart_ai() {
    ai_runtime stop \
        >> "$LOG_DIR/ai-autostart.log" 2>&1 || true
    start_ai
}


restart_https() {
    "$HTTPS_MANAGER" restart >> "$LOG_DIR/https-autostart.log" 2>&1
}


restart_vaultwarden() {
    "$VAULTWARDEN_MANAGER" restart >> "$LOG_DIR/vaultwarden-autostart.log" 2>&1
}


restart_adguardhome() {
    "$ADGUARDHOME_MANAGER" restart >> "$LOG_DIR/adguardhome-autostart.log" 2>&1
}


backup_is_recent() {
    local backup_dir="$DATA_DIR/backups"
    local interval_minutes=$((BACKUP_INTERVAL_HOURS * 60))

    [ -d "$backup_dir" ] && find "$backup_dir" \
        -type f \
        -name 'cloud-in-buzunar-*.tar.gz' \
        -mmin "-$interval_minutes" \
        -print \
        -quit \
        | grep -q .
}


# Backup-ul e creat de serverul Rust (etapa 8f); Python rămâne rezervă dacă binarul lipsește.
backup_create() {
    if [ -x "$RUST_BIN" ]; then
        "$RUST_BIN" backup create --keep "$BACKUP_KEEP"
    else
        "$PYTHON" -m app.backup create --keep "$BACKUP_KEEP"
    fi
}

# Vaultwarden are propria scadență: copia aplicației poate fi făcută de cron, iar atunci
# pasul din start_backup_if_due nu mai ajungea la el.
start_vaultwarden_backup_if_due() {
    [ "$BACKUP_ENABLED" = true ] && [ "$START_VAULTWARDEN" = true ] || return 0
    [ -x "$VAULTWARDEN_MANAGER" ] || return 0
    [ -d "$DATA_DIR/vaultwarden/data" ] || return 0
    if [ -d "$DATA_DIR/backups/vaultwarden" ] && find "$DATA_DIR/backups/vaultwarden" \
        -name 'vaultwarden-*.tar.gz' -mmin "-$((BACKUP_INTERVAL_HOURS * 60))" -print -quit | grep -q .; then
        return 0
    fi
    if "$VAULTWARDEN_MANAGER" backup >> "$BACKUP_LOG" 2>&1; then
        log_message INFO "Copia de siguranță Vaultwarden s-a terminat."
    else
        log_message ERROR "Copia de siguranță Vaultwarden a eșuat."
    fi
}

# Pachetul de mutare (kit.rs): zilnic, după ce proprietarul și-a ales parola.
start_kit_if_due() {
    [ "$BACKUP_ENABLED" = true ] && [ -x "$RUST_BIN" ] || return 0
    [ -f "$DATA_DIR/kit/key.json" ] || return 0
    if [ -d "$DATA_DIR/backups/kit" ] && find "$DATA_DIR/backups/kit" \
        -name 'cloud-kit-*.run' -mmin "-$((BACKUP_INTERVAL_HOURS * 60))" -print -quit | grep -q .; then
        return 0
    fi
    # După un eșec se reîncearcă peste 6 ore, nu din oră în oră.
    find "$RUNTIME_DIR/kit-attempt" -mmin -360 2>/dev/null | grep -q . && return 0
    : > "$RUNTIME_DIR/kit-attempt"
    (
        cd "$PROJECT_DIR" || exit 1
        if nice -n 10 "$RUST_BIN" kit create >> "$BACKUP_LOG" 2>&1; then
            log_message INFO "Pachetul de mutare a fost creat."
        else
            log_message ERROR "Pachetul de mutare nu a putut fi creat (vezi backup.log)."
        fi
    ) &
}

restart_rust() {
    local pid
    pid="$(cat "$RUST_PID_FILE" 2>/dev/null)"
    if [[ "$pid" =~ ^[0-9]+$ ]] && kill -0 "$pid" 2>/dev/null; then
        kill "$pid" 2>/dev/null
        sleep 2
    fi
    start_rust
}

start_backup_if_due() {
    [ "$BACKUP_ENABLED" = true ] || return 0
    backup_is_recent && return 0

    local lock_dir="$RUNTIME_DIR/backup.lock"

    if ! mkdir "$lock_dir" 2>/dev/null; then
        return 0
    fi

    (
        trap 'rmdir "$lock_dir" 2>/dev/null || true' EXIT
        cd "$PROJECT_DIR" || exit 1
        log_message INFO "Pornește copia de siguranță programată."

        if backup_create >> "$BACKUP_LOG" 2>&1; then
            log_message INFO "Copia de siguranță programată s-a terminat."
        else
            log_message ERROR "Copia de siguranță programată a eșuat."
        fi
    ) &
}


start_web_watchers_if_due() {
    python_api && [ -x "$PYTHON" ] || return 0

    local lock_dir="$RUNTIME_DIR/web-watchers.lock"

    if ! mkdir "$lock_dir" 2>/dev/null; then
        return 0
    fi

    (
        trap 'rmdir "$lock_dir" 2>/dev/null || true' EXIT
        cd "$PROJECT_DIR" || exit 1

        if ! "$PYTHON" -m app.web_watchers check-due --limit 3 \
            >> "$WEB_WATCHER_LOG" 2>&1; then
            log_message WARN \
                "Verificarea paginilor urmărite a eșuat; vezi $WEB_WATCHER_LOG."
        fi
    ) &
}


watchdog_is_running() {
    local process_id
    local command_line
    process_id="$(cat "$WATCHDOG_PID_FILE" 2>/dev/null || true)"

    case "$process_id" in
        ''|*[!0-9]*)
            return 1
            ;;
    esac

    kill -0 "$process_id" 2>/dev/null || return 1
    command_line="$(
        tr '\0' ' ' < "/proc/$process_id/cmdline" 2>/dev/null || true
    )"

    printf '%s\n' "$command_line" \
        | grep -Eq '(^|[ /])cloud-services\.sh watchdog([ ]|$)'
}


start_watchdog() {
    local attempt

    if watchdog_is_running; then
        return 0
    fi

    rm -f "$WATCHDOG_PID_FILE" "$WATCHDOG_HEARTBEAT_FILE"

    cd "$PROJECT_DIR" || return 1

    # Baza de date e creată/actualizată de serverul Rust (etapa 8a); Python doar ca rezervă.
    local -a init_database=("$RUST_BIN" init-database)
    if [ ! -x "$RUST_BIN" ]; then
        init_database=("$PYTHON" -c 'from app.database import initialize_database; initialize_database()')
    fi
    if ! env CLOUD_DATA_DIR="$DATA_DIR" "${init_database[@]}" >> "$WATCHDOG_LOG" 2>&1; then
        log_message ERROR \
            "Watchdog-ul nu poate porni: baza de date nu a fost inițializată."
        return 1
    fi

    nohup "${BASH:-/data/data/com.termux/files/usr/bin/bash}" \
        "$SCRIPT_PATH" watchdog \
        </dev/null >> "$WATCHDOG_LOG" 2>&1 &

    for attempt in 1 2 3 4 5; do
        if watchdog_is_running; then
            log_message INFO "Watchdog-ul a fost pornit."
            return 0
        fi

        sleep 1
    done

    log_message ERROR "Watchdog-ul nu a putut fi pornit."
    return 1
}


stop_watchdog() {
    local process_id
    local attempt
    process_id="$(cat "$WATCHDOG_PID_FILE" 2>/dev/null || true)"

    if ! watchdog_is_running; then
        rm -f "$WATCHDOG_PID_FILE" "$WATCHDOG_HEARTBEAT_FILE"
        log_message INFO "Watchdog-ul este deja oprit."
        return 0
    fi

    kill "$process_id" 2>/dev/null || true
    terminate_child_processes "$process_id"

    for attempt in 1 2 3 4 5; do
        if ! kill -0 "$process_id" 2>/dev/null; then
            rm -f "$WATCHDOG_PID_FILE" "$WATCHDOG_HEARTBEAT_FILE"
            log_message INFO "Watchdog-ul a fost oprit intenționat."
            return 0
        fi

        sleep 1
    done

    log_message ERROR "Watchdog-ul nu s-a oprit în timpul alocat."
    return 1
}


run_watchdog() {
    if watchdog_is_running && [ "$(cat "$WATCHDOG_PID_FILE")" != "$$" ]; then
        log_message INFO "Există deja un watchdog activ; instanța duplicată se oprește."
        return 0
    fi

    printf '%s\n' "$$" > "$WATCHDOG_PID_FILE"
    chmod 600 "$WATCHDOG_PID_FILE"
    trap 'rm -f "$WATCHDOG_PID_FILE" "$WATCHDOG_HEARTBEAT_FILE"' EXIT
    trap 'exit 0' INT TERM

    local web_failures=0
    local rust_failures=0
    local aria_failures=0
    local transmission_failures=0
    local ai_failures=0
    local https_failures=0
    local vaultwarden_failures=0
    local adguardhome_failures=0
    local last_backup_check=0
    local last_web_watcher_check=0
    local current_time
    local watchdog_interval

    log_message INFO "Watchdog-ul monitorizează serviciile."

    while true; do
        load_config
        watchdog_interval="$(validated_watchdog_interval)"

        if [ "${WATCHDOG_INTERVAL_SECONDS:-60}" != "$watchdog_interval" ]; then
            log_message WARN \
                "WATCHDOG_INTERVAL_SECONDS este invalid; se folosește 60 secunde."
        fi

        write_watchdog_heartbeat

        if [ "$START_SSHD" = true ] \
            && ! process_matches '(^|/)sshd( |$)'; then
            log_message WARN "sshd s-a oprit; se încearcă repornirea."
            start_sshd || true
        fi

        if [ "$START_WEB" = true ] && python_api; then
            if web_is_healthy; then
                web_failures=0
            else
                web_failures=$((web_failures + 1))

                if [ "$web_failures" -ge 3 ] || ! process_matches "$PROJECT_DIR/.venv/bin/gunicorn.*app.main:app"; then
                    log_message WARN \
                        "Serverul web nu răspunde; se repornește."
                    restart_web || true
                    web_failures=0
                fi
            fi
        fi

        if rust_enabled; then
            if rust_is_healthy; then
                rust_failures=0
            else
                rust_failures=$((rust_failures + 1))
                if [ "$rust_failures" -ge 2 ] || ! rust_pid >/dev/null; then
                    start_rust || true
                    rust_failures=0
                fi
            fi
        fi

        rust_agent_is_fresh || run_thermal_guardian_check

        if [ "$START_AI" != true ]; then
            run_ai_idle_check || true
        fi

        if [ "$START_ARIA2" = true ] \
            && ! thermal_service_is_suspended aria2; then
            if port_responds 6800; then
                aria_failures=0
            else
                aria_failures=$((aria_failures + 1))

                if [ "$aria_failures" -ge 3 ]; then
                    log_message WARN "aria2 nu răspunde; se repornește."
                    restart_aria2 || true
                    aria_failures=0
                fi
            fi
        fi

        if [ "$START_TRANSMISSION" = true ] \
            && ! thermal_service_is_suspended transmission; then
            if port_responds 9091; then
                transmission_failures=0
            else
                transmission_failures=$((transmission_failures + 1))

                if [ "$transmission_failures" -ge 3 ]; then
                    log_message WARN \
                        "Transmission nu răspunde; se repornește."
                    restart_transmission || true
                    transmission_failures=0
                fi
            fi
        fi

        if [ "$START_AI" = true ] \
            && ! thermal_service_is_suspended ai; then
            if ai_is_healthy; then
                ai_failures=0
            else
                ai_failures=$((ai_failures + 1))

                if [ "$ai_failures" -ge 3 ]; then
                    log_message WARN "AI-ul nu răspunde; se repornește."
                    restart_ai || true
                    ai_failures=0
                fi
            fi
        fi

        if [ "$START_HTTPS" = true ]; then
            if ! web_is_healthy || https_is_healthy; then
                https_failures=0
            else
                https_failures=$((https_failures + 1))

                if [ "$https_failures" -ge 3 ] || ! process_matches 'caddy run .*Caddyfile'; then
                    log_message WARN "Proxy-ul HTTPS nu răspunde; se repornește."
                    restart_https || true
                    https_failures=0
                fi
            fi
        fi

        if [ "$START_VAULTWARDEN" = true ]; then
            if vaultwarden_is_healthy; then
                vaultwarden_failures=0
            else
                vaultwarden_failures=$((vaultwarden_failures + 1))
                if [ "$vaultwarden_failures" -ge 3 ]; then
                    log_message WARN "Vaultwarden nu răspunde; se repornește."
                    restart_vaultwarden || true
                    vaultwarden_failures=0
                fi
            fi
        fi

        if [ "$START_ADGUARDHOME" = true ]; then
            if adguardhome_is_healthy; then
                adguardhome_failures=0
            else
                adguardhome_failures=$((adguardhome_failures + 1))
                if [ "$adguardhome_failures" -ge 3 ]; then
                    log_message WARN "AdGuard Home nu răspunde; se repornește."
                    restart_adguardhome || true
                    adguardhome_failures=0
                fi
            fi
        fi

        current_time="$(date +%s)"

        if [ $((current_time - last_backup_check)) -ge 3600 ]; then
            start_backup_if_due
            start_vaultwarden_backup_if_due
            start_kit_if_due
            last_backup_check="$current_time"
        fi

        if [ $((current_time - last_web_watcher_check)) -ge 300 ]; then
            # Agentul Rust pornește verificarea doar când o urmărire e scadentă.
            rust_agent_is_fresh || start_web_watchers_if_due
            last_web_watcher_check="$current_time"
        fi

        sleep "$watchdog_interval" &
        wait "$!" || true
    done
}


print_service_status() {
    printf 'CloudInBuzunar\n'
    if rust_enabled; then
        printf '  Rust:         %s\n' "$(rust_is_healthy && echo online || echo offline)"
    fi
    if python_api; then
        printf '  Web:          %s\n' \
            "$(web_is_healthy && echo online || echo offline)"
    else
        printf '  Web:          %s\n' "fără Python (răspunde serverul Rust)"
    fi
    printf '  SSH:          %s\n' \
        "$(process_matches '(^|/)sshd( |$)' && echo online || echo offline)"
    printf '  aria2:        %s\n' \
        "$(port_responds 6800 && echo online || echo offline)"
    printf '  Transmission: %s\n' \
        "$(port_responds 9091 && echo online || echo offline)"
    printf '  AI:           %s\n' \
        "$(ai_is_healthy && echo online || echo offline)"
    printf '  HTTPS:        %s\n' \
        "$(https_is_healthy && echo online || echo offline)"
    printf '  Vaultwarden:  %s\n' \
        "$(vaultwarden_is_healthy && echo online || echo offline)"
    printf '  AdGuard Home: %s\n' \
        "$(adguardhome_is_healthy && echo online || echo offline)"
    printf '  Watchdog:     %s\n' \
        "$(watchdog_is_running && echo online || echo offline)"
    if [ -r "$WATCHDOG_HEARTBEAT_FILE" ]; then
        printf '  Ultimul eșantion watchdog: %s\n' \
            "$(date -d "@$(cat "$WATCHDOG_HEARTBEAT_FILE")" '+%Y-%m-%d %H:%M:%S' 2>/dev/null || echo necunoscut)"
    fi
    if [ -r "$WATCHDOG_SAMPLE_FILE" ]; then
        printf '  Ultimul istoric salvat: %s\n' \
            "$(date -d "@$(cat "$WATCHDOG_SAMPLE_FILE")" '+%Y-%m-%d %H:%M:%S' 2>/dev/null || echo necunoscut)"
    fi
    printf '  Protecție termică: %s\n' \
        "$(if python_api && [ -x "$PYTHON" ]; then "$PYTHON" -m app.thermal_guardian status 2>/dev/null || echo indisponibil; else echo 'gestionată de agentul Rust'; fi)"
    printf '  AI la boot:   %s\n' "$START_AI"
    printf '  Backup zilnic: %s (păstrează %s)\n' \
        "$BACKUP_ENABLED" "$BACKUP_KEEP"
}


case "${1:-}" in
    start)
        start_all
        start_watchdog
        ;;
    boot)
        start_all
        start_watchdog
        ;;
    watchdog)
        run_watchdog
        ;;
    watchdog-start)
        start_watchdog
        ;;
    watchdog-stop)
        stop_watchdog
        ;;
    watchdog-restart)
        stop_watchdog || true
        start_watchdog
        ;;
    watchdog-sample)
        if run_thermal_guardian_check; then
            log_message INFO "Eșantionul CPU/temperatură a fost salvat."
        else
            exit 1
        fi
        ;;
    migration-restart)
        sleep 2
        restart_web
        # Cheia sesiunilor și configurația pot veni din migrare: serverul Rust le recitește.
        rust_enabled && restart_rust
        start_watchdog
        ;;
    status)
        print_service_status
        ;;
    check)
        start_all
        start_backup_if_due
        ;;
    kit-setup)
        # Parola o scrie proprietarul, în terminal; apoi se face primul pachet de mutare.
        cd "$PROJECT_DIR"
        "$RUST_BIN" kit passphrase
        printf 'Fac primul pachet (sub două minute)...\n'
        "$RUST_BIN" kit create
        ;;
    transmission-start)
        start_transmission
        ;;
    transmission-stop)
        stop_transmission
        ;;
    aria2-start)
        start_aria2
        ;;
    aria2-stop)
        stop_aria2
        ;;
    ai-start)
        start_ai
        ;;
    ai-stop)
        stop_ai
        ;;
    rust-start)
        start_rust
        ;;
    web-restart)
        restart_web
        ;;
    https-start)
        start_https
        ;;
    https-stop)
        stop_https
        ;;
    vaultwarden-start)
        start_vaultwarden
        ;;
    vaultwarden-stop)
        stop_vaultwarden
        ;;
    vaultwarden-restart)
        restart_vaultwarden
        ;;
    adguardhome-start)
        start_adguardhome
        ;;
    adguardhome-stop)
        stop_adguardhome
        ;;
    adguardhome-restart)
        restart_adguardhome
        ;;
    *)
        printf '%s\n' \
            "Utilizare: $0 {start|boot|watchdog|watchdog-start|watchdog-stop|watchdog-restart|watchdog-sample|migration-restart|status|check|aria2-start|aria2-stop|transmission-start|transmission-stop|ai-start|ai-stop|rust-start|web-restart|https-start|https-stop|vaultwarden-start|vaultwarden-stop|vaultwarden-restart|adguardhome-start|adguardhome-stop|adguardhome-restart}"
        exit 1
        ;;
esac
