#!/data/data/com.termux/files/usr/bin/bash
# Installs CloudInBuzunar on an Android phone, inside Termux. Safe to run again.

set -Eeuo pipefail
umask 077

SCRIPT_DIR="$(cd "${BASH_SOURCE[0]%/*}" && pwd)"
PROJECT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DATA_DIR="$HOME/cloud-in-buzunar-data"
SERVER="$PROJECT_DIR/server/target/release/cloud-server"
SETTINGS="$DATA_DIR/autostart.conf"
# The build needs about 1.2 GB, the packages about 1.5 GB.
NEEDED_MB=3500

WITH_AI=false
SKIP_PACKAGES=false
SKIP_AUTOSTART=false
SKIP_HTTPS=false
DRY_RUN=false
PASSWORD_STDIN=false
IMPORT_ARCHIVE=""
ADMIN_USERNAME=""
HOSTS=()

usage() {
    cat <<'EOF'
Installs CloudInBuzunar on an Android phone (Termux, 64-bit ARM).

Usage:
  scripts/install-cloud-in-buzunar.sh --admin NAME [options]

Options:
  --admin NAME        Create the first administrator; the password is asked.
  --host ADDRESS      An address of this phone for the browser: an IP or a DNS
                      name. Can be repeated. Found by itself if left out.
  --with-ai           Also install llama.cpp, for the local assistant.
  --without-ai        Do not install it (default).
  --import ARCHIVE    Bring the data of another installation (a migration archive).
  --skip-packages     Do not run pkg.
  --skip-https        Do not configure HTTPS. Without it only the phone itself
                      can open the server.
  --skip-autostart    Do not start anything, now or after a reboot.
  --password-stdin    Read the administrator's password from standard input.
  --dry-run           Show the steps without changing anything.
  -h, --help          Show this help.

Run it from a clone of the repository. The server is compiled on the phone from
that source code, in 10 to 25 minutes; no program is downloaded from anywhere
except the Termux packages and the Rust libraries named in server/Cargo.lock.
EOF
}

die() {
    printf '\nError: %s\n' "$*" >&2
    exit 1
}

STEP=0
stopped() {
    printf '\nThe installation stopped at step %s/7, at this command:\n  %s\n' "$STEP" "$1" >&2
    printf 'What was done is kept: correct the problem, then run the same command again.\n' >&2
}
trap 'stopped "$BASH_COMMAND"' ERR

step() {
    STEP=$((STEP + 1))
    printf '\n[%s/7] %s\n' "$STEP" "$*"
}

run() {
    if "$DRY_RUN"; then
        printf '  '
        printf '%q ' "$@"
        printf '\n'
    else
        "$@"
    fi
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --with-ai) WITH_AI=true ;;
        --without-ai) WITH_AI=false ;;
        --skip-packages) SKIP_PACKAGES=true ;;
        --skip-https) SKIP_HTTPS=true ;;
        --skip-autostart) SKIP_AUTOSTART=true ;;
        --password-stdin) PASSWORD_STDIN=true ;;
        --dry-run) DRY_RUN=true ;;
        --import | --admin | --host)
            [ "$#" -ge 2 ] || die "$1 needs a value."
            case "$1" in
                --import) IMPORT_ARCHIVE="$2" ;;
                --admin) ADMIN_USERNAME="$2" ;;
                --host) HOSTS+=("$2") ;;
            esac
            shift
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            usage >&2
            die "Unknown option: $1"
            ;;
    esac
    shift
done

[ "$(uname -m)" = "aarch64" ] || die "A 64-bit ARM (aarch64) Android phone is needed."
command -v pkg >/dev/null 2>&1 || die "Run this inside Termux."
case "${PREFIX:-}" in
    /data/data/*/files/usr) ;;
    *) die "This does not look like a working Termux installation." ;;
esac
[ -f "$PROJECT_DIR/server/Cargo.lock" ] && [ -d "$PROJECT_DIR/app/templates" ] \
    || die "The source code is incomplete in $PROJECT_DIR. Clone the repository again."
if [ -n "$ADMIN_USERNAME" ] && ! [[ "$ADMIN_USERNAME" =~ ^[A-Za-z0-9_.-]{3,32}$ ]]; then
    die "The administrator's name needs 3 to 32 letters, digits, dots, hyphens or underscores."
fi
for host in "${HOSTS[@]}"; do
    [[ "$host" =~ ^[A-Za-z0-9._-]+$ ]] || die "Not a usable address: $host"
done
if [ -n "$IMPORT_ARCHIVE" ]; then
    [[ "$IMPORT_ARCHIVE" = /* ]] || IMPORT_ARCHIVE="$PWD/$IMPORT_ARCHIVE"
    [ -f "$IMPORT_ARCHIVE" ] || die "There is no such archive: $IMPORT_ARCHIVE"
fi

cd "$PROJECT_DIR"
printf 'CloudInBuzunar\n  source code: %s\n  data:        %s\n' "$PROJECT_DIR" "$DATA_DIR"

step "Installing the Termux packages"
if "$SKIP_PACKAGES"; then
    printf 'Skipped.\n'
else
    packages=(
        aria2 binutils caddy clang curl ffmpeg git iproute2 net-tools openssh openssl
        procps psmisc rust sqlite termux-api transmission
    )
    "$WITH_AI" && packages+=(llama-cpp)
    export DEBIAN_FRONTEND=noninteractive
    run pkg update -y -o Dpkg::Options::=--force-confnew
    run pkg install -y -o Dpkg::Options::=--force-confnew "${packages[@]}"
fi

step "Compiling the server"
if ! "$DRY_RUN" && [ ! -x "$SERVER" ]; then
    free_mb="$(df -Pk "$PROJECT_DIR" | awk 'NR == 2 {print int($4 / 1024)}')"
    [ "${free_mb:-0}" -ge "$NEEDED_MB" ] || die "At least $NEEDED_MB MB of free space are needed; there are ${free_mb:-0}."
    command -v cargo >/dev/null 2>&1 || die "Rust is missing. Run: pkg install rust"
fi
printf 'The first time this takes 10 to 25 minutes. Keep the phone plugged in.\n'
# Android would otherwise slow Termux down as soon as the screen turns off.
"$DRY_RUN" || termux-wake-lock 2>/dev/null || true
run cargo build --release --locked --manifest-path "$PROJECT_DIR/server/Cargo.toml"
if ! "$DRY_RUN"; then
    [ -x "$SERVER" ] || die "The server was not compiled. Look at the messages above."
fi

step "Preparing the data folder"
folders=(
    "$DATA_DIR" "$DATA_DIR"/{backups,logs,runtime,aria2,uploads,media,models,monitor-recordings}
    "$DATA_DIR/downloads" "$DATA_DIR/downloads/aria2" "$DATA_DIR/downloads/transmission"
)
run mkdir -p "${folders[@]}"
run chmod 700 "${folders[@]}" "$PROJECT_DIR"/scripts/*.sh
run "$SERVER" init-database
if [ ! -f "$DATA_DIR/aria2/rpc-secret" ]; then
    if "$DRY_RUN"; then
        printf '  [a random secret for aria2]\n'
    else
        head -c 32 /dev/urandom | base64 | tr '+/' '-_' | tr -d '=\n' > "$DATA_DIR/aria2/rpc-secret"
    fi
fi
if [ ! -f "$DATA_DIR/aria2/aria2.conf" ]; then
    if "$DRY_RUN"; then
        printf '  [the configuration of aria2]\n'
    else
        cat > "$DATA_DIR/aria2/aria2.conf" <<EOF
enable-rpc=true
rpc-listen-all=false
rpc-listen-port=6800
rpc-save-upload-metadata=true
continue=true
file-allocation=none
max-concurrent-downloads=3
dir=$DATA_DIR/downloads/aria2
EOF
    fi
fi
# The Rust server answers alone; the Python version in app/ is only the reference for the tests.
set_option() {
    if "$DRY_RUN"; then
        printf '  [%s=%s in %s]\n' "$1" "$2" "$SETTINGS"
        return
    fi
    touch "$SETTINGS"
    if grep -q "^$1=" "$SETTINGS"; then
        sed -i "s/^$1=.*/$1=$2/" "$SETTINGS"
    else
        printf '%s=%s\n' "$1" "$2" >> "$SETTINGS"
    fi
}
set_option START_WEB true
set_option PYTHON_API false

step "Bringing data and accounts"
if [ -n "$IMPORT_ARCHIVE" ]; then
    run "$SERVER" migrate verify "$IMPORT_ARCHIVE"
    run "$SERVER" migrate import "$IMPORT_ARCHIVE" --yes --confirm "$(basename "$IMPORT_ARCHIVE")"
fi
if [ -n "$ADMIN_USERNAME" ]; then
    if ! "$DRY_RUN" && "$SERVER" user list | awk '{print tolower($2)}' | grep -qxF -- "${ADMIN_USERNAME,,}"; then
        printf 'The account %s already exists; it was left as it is.\n' "$ADMIN_USERNAME"
    else
        create=("$SERVER" user create "$ADMIN_USERNAME" --role admin)
        "$PASSWORD_STDIN" && create+=(--stdin)
        printf 'Choose the password of %s.\n' "$ADMIN_USERNAME"
        # A typing mistake must not undo half an hour of work.
        until run "${create[@]}"; do
            "$PASSWORD_STDIN" && die "The administrator was not created."
            printf 'Try again.\n'
        done
    fi
elif [ -z "$IMPORT_ARCHIVE" ]; then
    printf 'No account was made. Later: %s user create NAME --role admin\n' "$SERVER"
fi

step "Configuring HTTPS"
if [ "${#HOSTS[@]}" -eq 0 ]; then
    while IFS= read -r address; do
        [ -n "$address" ] && HOSTS+=("$address")
    done < <(
        { ip -4 -o addr show 2>/dev/null || true; ifconfig 2>/dev/null || true; } \
            | grep -oE 'inet (addr:)?[0-9]+(\.[0-9]+){3}' | grep -oE '[0-9]+(\.[0-9]+){3}' \
            | grep -v '^127\.' | sort -u || true
    )
fi
if "$SKIP_HTTPS"; then
    printf 'Skipped.\n'
elif [ -f "$DATA_DIR/caddy/proxy.conf" ]; then
    printf 'Already configured; change it with scripts/configure-https.sh.\n'
elif [ "${#HOSTS[@]}" -eq 0 ]; then
    printf 'No address was found. Connect to the Wi-Fi, then run:\n  scripts/configure-https.sh --rust-only --host ADDRESS --start\n'
else
    arguments=(--rust-only --host "${HOSTS[0]}")
    for host in "${HOSTS[@]:1}"; do
        arguments+=(--additional-host "$host")
    done
    run bash "$PROJECT_DIR/scripts/configure-https.sh" "${arguments[@]}"
fi

step "Starting the server"
if "$SKIP_AUTOSTART"; then
    printf 'Skipped.\n'
else
    if "$WITH_AI"; then
        run bash "$PROJECT_DIR/scripts/install-termux-autostart.sh" --with-ai
    else
        run bash "$PROJECT_DIR/scripts/install-termux-autostart.sh" --without-ai
    fi
    if ! "$DRY_RUN"; then
        ready=false
        for _attempt in $(seq 1 30); do
            if curl -fs -o /dev/null http://127.0.0.1:8082/api/live; then
                ready=true
                break
            fi
            sleep 2
        done
        "$ready" || die "The server does not answer. Look at $DATA_DIR/logs/cloud-server.log, then run this again."
    fi
fi

step "The certificate"
root="$DATA_DIR/caddy/data/caddy/pki/authorities/local/root.crt"
if [ -f "$root" ] && [ -d "$HOME/storage/downloads" ]; then
    run install -m 644 "$root" "$HOME/storage/downloads/CloudInBuzunar-root.crt"
    printf 'Copied to the Download folder of this phone: CloudInBuzunar-root.crt\n'
elif "$SKIP_HTTPS" || "$SKIP_AUTOSTART"; then
    printf 'Made when the server first starts.\n'
else
    printf 'It is at %s\n' "$root"
fi
printf 'Install it once on each device that opens the server, as a trusted authority.\n'

printf '\nDone.\n'
if ! "$SKIP_HTTPS"; then
    port=8443
    for host in "${HOSTS[@]}"; do
        printf '  https://%s:%s\n' "$host" "$port"
    done
fi
cat <<'EOF'

Left to do by hand:
  1. Android settings: battery "unrestricted" for Termux and Termux:Boot.
  2. Install Termux:Boot from the same source as Termux and open it once, so the
     server comes back after a reboot.
  3. In the router, reserve this phone's address, so it does not change.
Everything else (VPN, camera app, voices, AdGuard Home, passwords) is optional and
described in docs/OPERATIONS.md. Root is needed only for some of it.
EOF
