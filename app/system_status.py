import json
import os
import shutil
import socket
import sqlite3
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor, as_completed
from datetime import datetime, timezone
from functools import wraps
from pathlib import Path
from threading import Lock

from flask import (
    Blueprint,
    abort,
    jsonify,
    redirect,
    render_template,
    request,
    session,
    url_for,
)

from app.background_monitor import collect_background_snapshot
from app.ai_runtime import get_runtime_status
from app.database import (
    DATABASE_PATH,
    find_user_by_id,
    get_active_monitor_source,
    get_monitor_recording_settings,
    list_system_metrics,
)
from app.device_power import (
    DevicePowerError,
    apply_charge_limit,
    collect_power_snapshot,
)
from app.downloads import (
    Aria2Error,
    TransmissionError,
    aria2_call,
    transmission_call,
)
from app.speech_activity import speech_analysis_available
from app.service_control import (
    ServiceControlError,
    ai_is_enabled,
    aria2_is_enabled,
    set_ai_enabled,
    set_aria2_enabled,
    set_transmission_enabled,
    transmission_is_enabled,
)
from app.thermal_guardian import (
    ThermalPolicyError,
    get_guardian_status,
    get_thermal_policy,
    save_thermal_policy,
)


system_status_blueprint = Blueprint("system_status", __name__)

DATA_DIR = Path.home() / "cloud-in-buzunar-data"
BACKUP_DIR = DATA_DIR / "backups"
AUTOSTART_CONFIG_FILE = DATA_DIR / "autostart.conf"
WATCHDOG_PID_FILE = DATA_DIR / "runtime" / "cloud-watchdog.pid"
SERVICE_LOG_FILE = DATA_DIR / "logs" / "cloud-services.log"
ADGUARDHOME_DIR = DATA_DIR / "adguardhome"
ADGUARDHOME_BINARY = ADGUARDHOME_DIR / "app" / "AdGuardHome"
ADGUARDHOME_CONFIG = ADGUARDHOME_DIR / "config" / "AdGuardHome.yaml"
ADGUARDHOME_SETTINGS = ADGUARDHOME_DIR / "adguardhome.env"
SERVER_STARTED_AT = time.monotonic()
BATTERY_CACHE_SECONDS = 5
BATTERY_CACHE_LOCK = Lock()
BATTERY_CACHE = {
    "collected_at": 0.0,
    "value": None,
}


def get_session_user():
    user_id = session.get("user_id")

    if user_id is None:
        return None

    user = find_user_by_id(user_id)

    if user is None or not user["is_active"]:
        session.clear()
        return None

    return user


def require_status_admin(view_function):
    @wraps(view_function)
    def wrapped_view(*args, **kwargs):
        user = get_session_user()

        if user is None:
            return jsonify({"error": "Authentication required"}), 401

        if user["role"] != "admin":
            return jsonify(
                {"error": "Administrator access required"}
            ), 403

        return view_function(*args, **kwargs)

    return wrapped_view


def format_bytes(value):
    size = float(max(0, value))
    units = ["B", "KB", "MB", "GB", "TB"]
    unit = units[0]

    for unit in units:
        if size < 1024 or unit == units[-1]:
            break

        size /= 1024

    precision = 0 if unit == "B" else 1
    return f"{size:.{precision}f} {unit}"


def format_duration(seconds):
    total_seconds = max(0, int(seconds))
    days, remainder = divmod(total_seconds, 86400)
    hours, remainder = divmod(remainder, 3600)
    minutes, _ = divmod(remainder, 60)

    if days:
        return f"{days}d {hours}h"

    if hours:
        return f"{hours}h {minutes}m"

    return f"{minutes}m"


def service_result(
    service_id,
    name,
    state,
    summary,
    metrics=None,
    impact="none",
):
    return {
        "id": service_id,
        "name": name,
        "state": state,
        "summary": summary,
        "metrics": metrics or [],
        "impact": impact,
    }


def metric(label, value):
    return {"label": label, "value": str(value)}


def read_system_uptime():
    # Android hides /proc/uptime from apps; the kernel clock has the same value.
    try:
        return time.clock_gettime(time.CLOCK_BOOTTIME)
    except (AttributeError, OSError):
        return time.monotonic() - SERVER_STARTED_AT


def collect_web_service():
    description = "The Flask/Gunicorn application is responding."
    try:
        proxy = (DATA_DIR / "caddy" / "proxy.conf").read_text().splitlines()
        if "RUST_SERVER=true" in proxy:
            description = "The Python API is responding. The Rust server is configured."
            with socket.create_connection(("127.0.0.1", 8082), timeout=1) as conn:
                conn.sendall(b"GET /api/live HTTP/1.0\r\nHost: localhost\r\n\r\n")
                if b" 200 " in conn.recv(128):
                    description = "The Rust server and the Python API are responding."
    except OSError:
        pass
    try:
        load_average = os.getloadavg()[0]
        load_value = f"{load_average:.2f}"
    except (AttributeError, OSError):
        load_value = "Unavailable"

    return service_result(
        "web",
        "Web server",
        "healthy",
        description,
        [
            metric("Worker PID", os.getpid()),
            metric("Device uptime", format_duration(read_system_uptime())),
            metric("1-minute load", load_value),
        ],
        impact="critical",
    )


def collect_database_service():
    started_at = time.monotonic()

    try:
        connection = sqlite3.connect(DATABASE_PATH, timeout=2)

        try:
            connection.execute("SELECT 1").fetchone()
        finally:
            connection.close()

        latency_ms = (time.monotonic() - started_at) * 1000
        size = DATABASE_PATH.stat().st_size
        return service_result(
            "database",
            "Database",
            "healthy",
            "SQLite is accessible and accepts queries.",
            [
                metric("Size", format_bytes(size)),
                metric("Check", f"{latency_ms:.0f} ms"),
            ],
            impact="critical",
        )
    except (OSError, sqlite3.Error) as error:
        return service_result(
            "database",
            "Database",
            "offline",
            f"SQLite could not be checked: {error}",
            impact="critical",
        )


def collect_storage_service():
    try:
        usage = shutil.disk_usage(DATA_DIR)
    except OSError as error:
        return service_result(
            "storage",
            "Storage",
            "offline",
            f"The storage space cannot be read: {error}",
            impact="critical",
        )

    used = usage.total - usage.free
    used_percent = used / usage.total * 100 if usage.total else 0

    if used_percent >= 95:
        state = "critical"
        summary = "Storage is almost completely full."
    elif used_percent >= 85:
        state = "warning"
        summary = "Free space is starting to run low."
    else:
        state = "healthy"
        summary = "There is enough free space."

    return service_result(
        "storage",
        "Storage",
        state,
        summary,
        [
            metric("Free", format_bytes(usage.free)),
            metric("Used", f"{used_percent:.1f}%"),
            metric("Total", format_bytes(usage.total)),
        ],
        impact="critical",
    )


def read_meminfo():
    values = {}

    for line in Path("/proc/meminfo").read_text(
        encoding="utf-8"
    ).splitlines():
        name, raw_value = line.split(":", 1)
        values[name] = int(raw_value.strip().split()[0]) * 1024

    return values


def collect_memory_service():
    try:
        memory = read_meminfo()
        total = memory["MemTotal"]
        available = memory["MemAvailable"]
        swap_total = memory.get("SwapTotal", 0)
        swap_free = memory.get("SwapFree", 0)
    except (OSError, ValueError, KeyError, IndexError):
        return service_result(
            "memory",
            "Memory",
            "unavailable",
            "RAM data is not available in this environment.",
        )

    available_percent = available / total * 100 if total else 0

    if available_percent < 7:
        state = "critical"
        summary = "Available memory is critically low."
    elif available_percent < 15:
        state = "warning"
        summary = "Available memory is low."
    else:
        state = "healthy"
        summary = "Available memory is within normal limits."

    metrics = [
        metric("Available", format_bytes(available)),
        metric("Total RAM", format_bytes(total)),
    ]

    if swap_total:
        metrics.append(
            metric("Swap used", format_bytes(swap_total - swap_free))
        )

    return service_result(
        "memory",
        "Memory",
        state,
        summary,
        metrics,
        impact="critical",
    )


def read_number(path):
    return float(Path(path).read_text(encoding="utf-8").strip())


def collect_battery_from_sysfs():
    base = Path("/sys/class/power_supply/battery")

    if not base.is_dir():
        return None

    result = {}

    try:
        result["percentage"] = int(read_number(base / "capacity"))
    except (OSError, ValueError):
        pass

    try:
        raw_temperature = read_number(base / "temp")
        if raw_temperature > 1000:
            raw_temperature /= 1000
        elif raw_temperature > 100:
            raw_temperature /= 10

        result["temperature"] = raw_temperature
    except (OSError, ValueError):
        pass

    try:
        result["status"] = (base / "status").read_text(
            encoding="utf-8"
        ).strip()
    except OSError:
        pass

    return result or None


def collect_battery_from_termux():
    command = shutil.which("termux-battery-status")

    if command is None:
        return None

    try:
        result = subprocess.run(
            [command],
            capture_output=True,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=3,
            check=False,
        )
        payload = json.loads(result.stdout)
    except (
        OSError,
        subprocess.TimeoutExpired,
        json.JSONDecodeError,
    ):
        return None

    if result.returncode != 0 or not isinstance(payload, dict):
        return None

    return payload


def collect_battery_data():
    now = time.monotonic()

    with BATTERY_CACHE_LOCK:
        if now - BATTERY_CACHE["collected_at"] < BATTERY_CACHE_SECONDS:
            return BATTERY_CACHE["value"]

        battery = collect_battery_from_sysfs()

        if not battery or "temperature" not in battery:
            termux_battery = collect_battery_from_termux()

            if termux_battery:
                battery = {**(battery or {}), **termux_battery}

        BATTERY_CACHE["collected_at"] = time.monotonic()
        BATTERY_CACHE["value"] = battery

        return battery


def collect_battery_service():
    battery = collect_battery_data()

    if not battery:
        return service_result(
            "battery",
            "Battery and temperature",
            "unavailable",
            "Battery data is not available.",
        )

    temperature = battery.get("temperature")

    try:
        temperature = float(temperature)
    except (TypeError, ValueError):
        temperature = None

    if temperature is not None and temperature >= 45:
        state = "critical"
        summary = "The phone is too hot; stop the heavy workloads."
    elif temperature is not None and temperature >= 40:
        state = "warning"
        summary = "The phone is warm; keep an eye on the temperature."
    else:
        state = "healthy"
        summary = "The battery temperature is normal."

    metrics = []

    if battery.get("percentage") is not None:
        metrics.append(metric("Charging", f"{battery['percentage']}%"))

    if temperature is not None:
        metrics.append(metric("Temperature", f"{temperature:.1f} °C"))

    if battery.get("status"):
        metrics.append(metric("Status", battery["status"]))

    return service_result(
        "battery",
        "Battery and temperature",
        state,
        summary,
        metrics,
        impact="critical",
    )


def collect_backup_service():
    try:
        archives = sorted(
            BACKUP_DIR.glob("cloud-in-buzunar-*.tar.gz"),
            key=lambda path: path.stat().st_mtime,
            reverse=True,
        )
    except OSError as error:
        return service_result(
            "backup",
            "Backup",
            "warning",
            f"The backup directory cannot be read: {error}",
            impact="warning",
        )

    if not archives:
        return service_result(
            "backup",
            "Backup",
            "warning",
            "There is no backup.",
            impact="warning",
        )

    newest = archives[0]
    newest_time = datetime.fromtimestamp(
        newest.stat().st_mtime,
        timezone.utc,
    )
    age = datetime.now(timezone.utc) - newest_time
    total_size = sum(path.stat().st_size for path in archives)
    stale = age.total_seconds() > 36 * 60 * 60

    return service_result(
        "backup",
        "Backup",
        "warning" if stale else "healthy",
        (
            "The latest backup is older than 36 hours."
            if stale
            else "The latest backup is recent."
        ),
        [
            metric("Latest", format_duration(age.total_seconds()) + " ago"),
            metric("Backups kept", len(archives)),
            metric("Space used", format_bytes(total_size)),
        ],
        impact="warning",
    )


def port_is_open(port):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=0.7):
            return True
    except OSError:
        return False


def collect_aria2_service():
    if not aria2_is_enabled():
        return service_result(
            "aria2",
            "aria2",
            "idle",
            "Stopped on purpose from the resource monitor.",
        )

    if not port_is_open(6800):
        return service_result(
            "aria2",
            "aria2",
            "offline",
            "The HTTP and magnet link service is not responding.",
            impact="warning",
        )

    try:
        version = aria2_call("getVersion") or {}
        return service_result(
            "aria2",
            "aria2",
            "healthy",
            "The download service is connected.",
            [metric("Version", version.get("version", "Unknown"))],
            impact="warning",
        )
    except Aria2Error as error:
        return service_result(
            "aria2",
            "aria2",
            "warning",
            f"The port responds, but the RPC reported: {error}",
            impact="warning",
        )


def collect_transmission_service():
    if not transmission_is_enabled():
        return service_result(
            "transmission",
            "Transmission",
            "idle",
            "Stopped on purpose from Download Manager.",
        )

    if not port_is_open(9091):
        return service_result(
            "transmission",
            "Transmission",
            "offline",
            "The BitTorrent service is not responding.",
            impact="warning",
        )

    try:
        details = transmission_call("session_get") or {}
        return service_result(
            "transmission",
            "Transmission",
            "healthy",
            "The BitTorrent service is connected.",
            [
                metric(
                    "Version",
                    details.get("version", "Unknown"),
                )
            ],
            impact="warning",
        )
    except TransmissionError as error:
        return service_result(
            "transmission",
            "Transmission",
            "warning",
            f"The port responds, but the RPC reported: {error}",
            impact="warning",
        )


def collect_ai_service():
    try:
        status = get_runtime_status()
    except (OSError, ValueError) as error:
        return service_result(
            "ai",
            "Local AI",
            "warning",
            f"The AI status cannot be read: {error}",
            impact="warning",
        )

    if not status["online"]:
        if ai_is_enabled():
            return service_result(
                "ai",
                "Local AI",
                "offline",
                "AI is enabled, but its process is not responding.",
                [metric("Configured model", status["model"])],
                impact="warning",
            )

        return service_result(
            "ai",
            "Local AI",
            "idle",
            "The model is stopped to save resources.",
            [metric("Model ready", status["model"])],
        )

    return service_result(
        "ai",
        "Local AI",
        "healthy",
        "llama.cpp is responding on the phone.",
        [
            metric("Model", status["model"]),
            metric("PID", status["pid"]),
        ],
    )


def collect_monitor_service():
    try:
        source = get_active_monitor_source()
        recording = get_monitor_recording_settings()
    except (OSError, sqlite3.Error) as error:
        return service_result(
            "monitor",
            "Monitor Android",
            "warning",
            f"The Monitor status cannot be read: {error}",
            impact="warning",
        )

    recording = recording or {
        "desired_mode": "off",
        "actual_mode": "off",
    }
    speech_status = (
        "active" if speech_analysis_available() else "FFmpeg missing"
    )

    if source is None:
        return service_result(
            "monitor",
            "Monitor Android",
            "idle",
            "The Android app is not armed right now.",
            [
                metric("REC configured", recording["desired_mode"]),
                metric("Speech analysis", speech_status),
            ],
        )

    source_state = source["actual_state"]
    state = "warning" if source_state == "error" else "healthy"
    summary = (
        source["error_message"]
        if source_state == "error" and source["error_message"]
        else "The Android app is armed and communicating with the server."
    )

    return service_result(
        "monitor",
        "Monitor Android",
        state,
        summary,
        [
            metric("Source", source_state),
            metric("REC requested", recording["desired_mode"]),
            metric("REC active", recording["actual_mode"]),
            metric("Speech analysis", speech_status),
        ],
        impact="warning",
    )


def read_adguardhome_port(name, default):
    try:
        lines = ADGUARDHOME_SETTINGS.read_text(
            encoding="utf-8",
        ).splitlines()
    except OSError:
        return default

    prefix = f"{name}="
    for line in lines:
        if not line.startswith(prefix):
            continue

        value = line.removeprefix(prefix).strip().strip("'\"")
        try:
            port = int(value)
        except ValueError:
            return default

        if 1 <= port <= 65535:
            return port
        return default

    return default


def tcp_port_is_open(port):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=1):
            return True
    except OSError:
        return False


def collect_adguardhome_service():
    if not ADGUARDHOME_BINARY.is_file():
        return service_result(
            "adguardhome",
            "AdGuard Home",
            "idle",
            "DNS filtering for the home network is not installed.",
        )

    admin_port = read_adguardhome_port(
        "ADGUARD_ADMIN_PORT",
        3000,
    )
    dns_port = read_adguardhome_port(
        "ADGUARD_DNS_PORT",
        1053,
    )
    admin_online = tcp_port_is_open(admin_port)
    dns_online = tcp_port_is_open(dns_port)

    if admin_online and not ADGUARDHOME_CONFIG.is_file():
        return service_result(
            "adguardhome",
            "AdGuard Home",
            "warning",
            "The service is waiting for its initial setup to be completed.",
            [
                metric("Dashboard", admin_port),
                metric("Internal DNS", dns_port),
            ],
            impact="warning",
        )

    if admin_online and dns_online:
        return service_result(
            "adguardhome",
            "AdGuard Home",
            "healthy",
            "Network DNS filtering is active.",
            [
                metric("Dashboard", admin_port),
                metric("Internal DNS", dns_port),
            ],
            impact="critical",
        )

    return service_result(
        "adguardhome",
        "AdGuard Home",
        "offline",
        "The home DNS is not responding; devices may lose name resolution.",
        [
            metric("Dashboard", "online" if admin_online else "offline"),
            metric("DNS", "online" if dns_online else "offline"),
        ],
        impact="critical",
    )


def read_watchdog_pid():
    try:
        process_id = int(
            WATCHDOG_PID_FILE.read_text(encoding="utf-8").strip()
        )
        command = Path(f"/proc/{process_id}/cmdline").read_bytes()
    except (OSError, ValueError):
        return None

    if b"cloud-services.sh\0watchdog" not in command:
        return None

    return process_id


def read_last_service_event():
    try:
        lines = SERVICE_LOG_FILE.read_text(
            encoding="utf-8",
            errors="replace",
        ).splitlines()
    except OSError:
        return None

    return lines[-1][-180:] if lines else None


def collect_supervisor_service():
    if not AUTOSTART_CONFIG_FILE.is_file():
        return service_result(
            "supervisor",
            "Autostart and watchdog",
            "idle",
            "Automatic startup is not configured yet.",
        )

    process_id = read_watchdog_pid()
    last_event = read_last_service_event()

    if process_id is None:
        return service_result(
            "supervisor",
            "Autostart and watchdog",
            "offline",
            "The watchdog is not running.",
            [metric("Latest event", last_event or "Unavailable")],
            impact="warning",
        )

    metrics = [metric("PID", process_id)]

    if last_event:
        metrics.append(metric("Latest event", last_event))

    return service_result(
        "supervisor",
        "Autostart and watchdog",
        "healthy",
        "The services are supervised automatically.",
        metrics,
        impact="warning",
    )


STATUS_COLLECTORS = [
    collect_web_service,
    collect_database_service,
    collect_storage_service,
    collect_memory_service,
    collect_battery_service,
    collect_backup_service,
    collect_aria2_service,
    collect_transmission_service,
    collect_ai_service,
    collect_adguardhome_service,
    collect_monitor_service,
    collect_supervisor_service,
]
STATUS_ORDER = [
    "web",
    "database",
    "storage",
    "memory",
    "battery",
    "backup",
    "aria2",
    "transmission",
    "ai",
    "adguardhome",
    "monitor",
    "supervisor",
]


def collect_system_status():
    results = {}

    with ThreadPoolExecutor(max_workers=6) as executor:
        futures = {
            executor.submit(collector): collector
            for collector in STATUS_COLLECTORS
        }

        for future in as_completed(futures):
            collector = futures[future]

            try:
                result = future.result()
            except Exception as error:
                service_id = collector.__name__.removeprefix(
                    "collect_"
                ).removesuffix("_service")
                result = service_result(
                    service_id,
                    service_id.capitalize(),
                    "warning",
                    f"The check failed: {error}",
                    impact="warning",
                )

            results[result["id"]] = result

    services = [results.get(service_id) for service_id in STATUS_ORDER]
    services = [service for service in services if service is not None]

    overall = "healthy"

    for service in services:
        if (
            service["impact"] == "critical"
            and service["state"] in {"critical", "offline"}
        ):
            overall = "critical"
            break

        if (
            service["impact"] in {"critical", "warning"}
            and service["state"] in {"warning", "critical", "offline"}
        ):
            overall = "warning"

    summaries = {
        "healthy": "All checked services are working normally.",
        "warning": "The server is working, but some items need checking.",
        "critical": "An essential service requires action.",
    }

    return {
        "overall": overall,
        "summary": summaries[overall],
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "services": services,
    }


@system_status_blueprint.get("/status")
def system_status_page():
    user = get_session_user()

    if user is None:
        return redirect(url_for("dashboard"))

    if user["role"] != "admin":
        abort(403)

    return render_template("status.html")


@system_status_blueprint.get("/api/system/status")
@require_status_admin
def system_status_api():
    return jsonify(collect_system_status())


@system_status_blueprint.get("/api/system/resources")
@require_status_admin
def system_resources_api():
    snapshot = collect_background_snapshot(
        0.3,
        include_android_processes=True,
    )
    payload = snapshot["resources"]
    battery = snapshot["power"].get("battery", {})
    temperature = battery.get("temperature_c")

    payload["temperature"] = {
        "available": temperature is not None,
        "celsius": temperature,
        "health": battery.get("health"),
    }

    return jsonify(payload)


@system_status_blueprint.get("/api/system/power")
@require_status_admin
def system_power_api():
    return jsonify(
        {
            **collect_power_snapshot(),
            "policy": get_thermal_policy(),
            "guardian": get_guardian_status(),
        }
    )


@system_status_blueprint.get("/api/system/history")
@require_status_admin
def system_history_api():
    try:
        hours = int(request.args.get("hours", 24))
    except (TypeError, ValueError):
        return jsonify({"error": "The history interval is invalid."}), 400

    if hours not in {6, 24, 48, 168}:
        return jsonify(
            {"error": "The interval must be 6, 24, 48 or 168 hours."}
        ), 400

    return jsonify({"hours": hours, "metrics": list_system_metrics(hours)})


@system_status_blueprint.post("/api/system/power/policy")
@require_status_admin
def system_power_policy_api():
    payload = request.get_json(silent=True)

    if not isinstance(payload, dict):
        return jsonify({"error": "The thermal configuration is invalid."}), 400

    allowed_fields = {
        "enabled",
        "warning_temperature_c",
        "critical_temperature_c",
        "recovery_temperature_c",
        "stop_ai",
        "stop_transmission",
        "stop_aria2_on_critical",
    }

    if set(payload) - allowed_fields:
        return jsonify({"error": "The configuration contains unknown fields."}), 400

    try:
        policy = save_thermal_policy(payload)
    except ThermalPolicyError as error:
        return jsonify({"error": str(error)}), 400

    return jsonify({"policy": policy, "message": "The protection was saved."})


@system_status_blueprint.post("/api/system/power/charge-limit")
@require_status_admin
def system_charge_limit_api():
    payload = request.get_json(silent=True)

    if not isinstance(payload, dict) or set(payload) != {"limit_percent"}:
        return jsonify({"error": "The charge limit is invalid."}), 400

    power = collect_power_snapshot()
    charge_control = power.get("battery", {}).get("charge_control", {})

    if not charge_control.get("supported"):
        return jsonify(
            {"error": "The kernel does not expose a compatible charge limit."}
        ), 409

    try:
        applied = apply_charge_limit(
            charge_control["driver"],
            payload["limit_percent"],
        )
        policy = save_thermal_policy({"charge_limit_percent": applied})
    except (DevicePowerError, ThermalPolicyError) as error:
        return jsonify({"error": str(error)}), 503

    return jsonify(
        {
            "limit_percent": applied,
            "policy": policy,
            "message": f"The charge limit was set to {applied}%.",
        }
    )


@system_status_blueprint.post(
    "/api/system/resources/services/<string:service_id>"
)
@require_status_admin
def system_resource_service_control(service_id):
    payload = request.get_json(silent=True)

    if (
        not isinstance(payload, dict)
        or type(payload.get("enabled")) is not bool
    ):
        return jsonify(
            {"error": "The enabled field must be a boolean."}
        ), 400

    controls = {
        "ai": ("Local AI", set_ai_enabled),
        "aria2": ("aria2", set_aria2_enabled),
        "transmission": ("Transmission", set_transmission_enabled),
    }
    control = controls.get(service_id)

    if control is None:
        return jsonify(
            {"error": "The service cannot be controlled from here."}
        ), 404

    display_name, set_enabled = control

    try:
        enabled = set_enabled(payload["enabled"])
    except ServiceControlError as error:
        return jsonify({"error": str(error)}), 503

    return jsonify(
        {
            "id": service_id,
            "enabled": enabled,
            "message": (
                f"{display_name} was started."
                if enabled
                else f"{display_name} was stopped."
            ),
        }
    )
