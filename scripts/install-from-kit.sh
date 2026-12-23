#!/data/data/com.termux/files/usr/bin/bash
# Reface serverul pe un telefon nou din pachetul de mutare. Pornit de `bash cloud-kit-….run`,
# după ce pachetul a fost verificat și despachetat; nu se rulează direct.

set -Eeuo pipefail
umask 077

FILES="${1:-}"
[ "$#" -gt 0 ] && shift
DATA_DIR="$HOME/cloud-in-buzunar-data"
PROJECT_DIR="$HOME/projects/cloud-in-buzunar"
SSH_DIR="${CLOUD_KIT_SSH_DIR:-${PREFIX:-/data/data/com.termux/files/usr}/etc/ssh}"
PENDING="$DATA_DIR/.kit-install-pending"
REHEARSAL=false
NEW_HOSTS=()

die() {
    printf 'Eroare: %s\n' "$*" >&2
    exit 1
}

step() {
    printf '\n[%s] %s\n' "$1" "$2"
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --rehearsal) REHEARSAL=true ;;
        --host)
            [ "$#" -ge 2 ] || die "--host necesită o adresă."
            [[ "$2" =~ ^[A-Za-z0-9._-]+$ ]] || die "Adresă invalidă: $2"
            NEW_HOSTS+=("$2")
            shift
            ;;
        *) die "Opțiune necunoscută: $1 (se pot folosi --host ADRESĂ și --rehearsal)" ;;
    esac
    shift
done

[ -f "$FILES/kit.json" ] || die "Pornește instalarea cu: bash cloud-kit-….run"

if [ ! -f "$PENDING" ]; then
    if [ -e "$DATA_DIR" ] || [ -e "$PROJECT_DIR" ]; then
        die "Pe acest telefon există deja CloudInBuzunar ($DATA_DIR). Nu suprascriu nimic."
    fi
fi

step 1/6 "Instalez programele din Termux"
if "$REHEARSAL"; then
    printf 'Probă: pas omis.\n'
else
    packages=(
        aria2 caddy curl ffmpeg git iproute2 net-tools openssh openssl procps
        proot psmisc sqlite termux-api transmission
    )
    grep -q '"ai": true' "$FILES/kit.json" && packages+=(llama-cpp)
    export DEBIAN_FRONTEND=noninteractive
    pkg update -y -o Dpkg::Options::=--force-confnew
    pkg install -y -o Dpkg::Options::=--force-confnew "${packages[@]}"
fi

step 2/6 "Pun datele, codul și cheile la locul lor"
# Mutările sunt instantanee (același disc). Dacă ceva se oprește, comanda poate fi repetată.
if [ -d "$FILES/data" ]; then
    : > "$FILES/data/.kit-install-pending"
    mv "$FILES/data" "$DATA_DIR"
fi
if [ -d "$FILES/project" ]; then
    mkdir -p "$(dirname "$PROJECT_DIR")"
    # Copie, nu mutare: scriptul acesta rulează chiar din dosarul de proiect.
    rm -rf "$PROJECT_DIR.new"
    cp -a "$FILES/project" "$PROJECT_DIR.new"
    rm -rf "$PROJECT_DIR"
    mv "$PROJECT_DIR.new" "$PROJECT_DIR"
fi
mkdir -p "$DATA_DIR"/{backups,logs,runtime,models,media,uploads,monitor-recordings,downloads/aria2,downloads/transmission}
chmod 700 "$DATA_DIR" "$DATA_DIR/runtime" "$PROJECT_DIR/scripts/"*.sh
if [ -d "$FILES/ssh" ]; then
    # Aceleași chei SSH: PC-ul recunoaște serverul și se conectează fără parolă, ca înainte.
    mkdir -p "$SSH_DIR" "$HOME/.ssh"
    find "$FILES/ssh" -mindepth 1 -maxdepth 1 ! -name authorized_keys -exec cp -a {} "$SSH_DIR/" \;
    if [ -f "$FILES/ssh/authorized_keys" ]; then
        touch "$HOME/.ssh/authorized_keys"
        while IFS= read -r line; do
            [ -z "$line" ] || grep -qxF -- "$line" "$HOME/.ssh/authorized_keys" \
                || printf '%s\n' "$line" >> "$HOME/.ssh/authorized_keys"
        done < "$FILES/ssh/authorized_keys"
        chmod 700 "$HOME/.ssh"
        chmod 600 "$HOME/.ssh/authorized_keys"
    fi
fi

step 3/6 "Verific accesul root"
SETTINGS="$DATA_DIR/autostart.conf"
set_option() {
    touch "$SETTINGS"
    if grep -q "^$1=" "$SETTINGS"; then
        sed -i "s/^$1=.*/$1=$2/" "$SETTINGS"
    else
        printf '%s=%s\n' "$1" "$2" >> "$SETTINGS"
    fi
}
# Serverul nou merge doar cu Rust, fără mediul Python.
set_option START_WEB true
set_option PYTHON_API false
HAS_ROOT=true
if ! "$REHEARSAL" && ! timeout 60 su -c true >/dev/null 2>&1; then
    HAS_ROOT=false
    set_option START_ADGUARDHOME false
    printf 'Fără root: AdGuard Home rămâne oprit, restul merge.\n'
fi

step 4/6 "Trec adresele telefonului nou în certificat"
addresses() {
    { ip -4 -o addr show 2>/dev/null || true; ifconfig 2>/dev/null || true; } \
        | grep -oE 'inet (addr:)?[0-9]+(\.[0-9]+){3}' | grep -oE '[0-9]+(\.[0-9]+){3}' \
        | grep -v '^127\.' | sort -u || true
}
is_tailscale() {
    [[ "$1" =~ ^100\.([0-9]+)\. ]] && [ "${BASH_REMATCH[1]}" -ge 64 ] && [ "${BASH_REMATCH[1]}" -le 127 ]
}
HTTPS_HOST=""
HTTPS_ADDITIONAL_HOSTS=""
HTTPS_PORT=8443
HTTPS_MODE=internal
if [ -f "$DATA_DIR/caddy/proxy.conf" ]; then
    # shellcheck source=/dev/null
    source "$DATA_DIR/caddy/proxy.conf"
fi
read -r -a old_hosts <<< "$HTTPS_HOST $HTTPS_ADDITIONAL_HOSTS"
if ! "$REHEARSAL" || [ "${#NEW_HOSTS[@]}" -eq 0 ]; then
    while IFS= read -r address; do
        [ -n "$address" ] && NEW_HOSTS+=("$address")
    done < <(addresses)
fi
hosts=()
for host in "${NEW_HOSTS[@]}" "${old_hosts[@]}"; do
    [ "$host" = 127.0.0.1 ] && continue
    [[ " ${hosts[*]} " == *" $host "* ]] || hosts+=("$host")
done
if [ "${#hosts[@]}" -gt 0 ] && [ "$HTTPS_MODE" = internal ] && command -v caddy >/dev/null 2>&1; then
    arguments=(--host "${hosts[0]}" --port "$HTTPS_PORT" --rust-only)
    for host in "${hosts[@]:1}"; do
        arguments+=(--additional-host "$host")
    done
    # Vaultwarden: aceleași adrese, pe portul lui. Domeniul se schimbă doar dacă adresa veche a dispărut.
    site="$DATA_DIR/caddy/sites/vaultwarden.caddy"
    vault="$DATA_DIR/vaultwarden/vaultwarden.env"
    if [ -f "$site" ] && [ -f "$vault" ]; then
        port="$(grep -oE '^https://[^ ,{]+:[0-9]+' "$site" | head -1 | grep -oE '[0-9]+$')"
        line=""
        for host in "${hosts[@]}"; do
            line+="${line:+, }https://$host:$port"
        done
        sed -i "1,/^https:/s#^https://.*{#$line {#" "$site"
        old_domain="$(sed -n 's#^VAULTWARDEN_DOMAIN=https://\([^:/]*\).*#\1#p' "$vault")"
        for host in "${NEW_HOSTS[@]}"; do
            if is_tailscale "$host" && is_tailscale "$old_domain" \
                && [[ " ${NEW_HOSTS[*]} " != *" $old_domain "* ]]; then
                sed -i "s#^VAULTWARDEN_DOMAIN=https://$old_domain#VAULTWARDEN_DOMAIN=https://$host#" "$vault"
            fi
        done
    fi
    bash "$PROJECT_DIR/scripts/configure-https.sh" "${arguments[@]}"
else
    printf 'Pas omis: rulează mai târziu scripts/configure-https.sh.\n'
fi

step 5/6 "Pornesc serverul"
if "$REHEARSAL"; then
    printf 'Probă: serverul nu e pornit.\n'
else
    if grep -q '^START_AI=true' "$SETTINGS"; then
        bash "$PROJECT_DIR/scripts/install-termux-autostart.sh" --with-ai
    else
        bash "$PROJECT_DIR/scripts/install-termux-autostart.sh" --without-ai
    fi
    ready=false
    for _attempt in $(seq 1 30); do
        if curl -fs -o /dev/null http://127.0.0.1:8082/api/live; then
            ready=true
            break
        fi
        sleep 2
    done
    "$ready" || die "Serverul nu răspunde încă. Vezi $DATA_DIR/logs/cloud-server.log, apoi repetă comanda."
fi

step 6/6 "Curăț fișierele temporare"
if [ -f "$FILES/apps/CloudInBuzunar.apk" ]; then
    if [ -d "$HOME/storage/downloads" ] && cp "$FILES/apps/CloudInBuzunar.apk" "$HOME/storage/downloads/"; then
        printf 'Aplicația CloudInBuzunar e în dosarul Download al telefonului.\n'
    else
        cp "$FILES/apps/CloudInBuzunar.apk" "$HOME/"
        printf 'Aplicația CloudInBuzunar: %s\n' "$HOME/CloudInBuzunar.apk"
    fi
fi
rm -f "$PENDING"
"$REHEARSAL" || rm -rf "$HOME/.cloud-kit-install"

printf '\nGata. Serverul are aceleași conturi, parole, fișiere și certificat.\n'
for host in "${hosts[@]}"; do
    printf '  https://%s:%s\n' "$host" "$HTTPS_PORT"
done
cat <<'EOT'

Au rămas de făcut cu mâna:
  1. Setări Android: baterie „fără restricții” pentru Termux, Termux:Boot, Termux:API și Tailscale.
  2. Deschide o dată Termux:Boot, ca serverul să pornească singur după repornire.
  3. Tailscale: șterge telefonul vechi din consolă, apoi dă-i celui nou adresa veche
     (Machines > … > Edit machine IPv4). Așa toate dispozitivele se conectează ca înainte.
  4. Router: rezervă-i telefonului nou adresa din casă a celui vechi.
  5. Instalează aplicația CloudInBuzunar și împerecheaz-o din pagina Monitor.
Nu au fost incluse: filmările, modelele AI și descărcările.
EOT
"$HAS_ROOT" || printf 'Fără root nu merg: AdGuard Home, limita de încărcare și o parte din senzori.\n'
