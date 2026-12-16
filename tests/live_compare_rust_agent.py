"""Compară agentul Rust cu verificarea Python, pe telefon, fără scrieri.

Nu face parte din suita automată (citește senzorii reali). Rulare pe A70:

    cd ~/projects/cloud-in-buzunar
    .venv/bin/python tests/live_compare_rust_agent.py [cale/către/cloud-server]

Ieșirea este 0 dacă toate câmpurile se potrivesc în toleranțe.
"""

import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

PROJECT_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT_DIR))

from app.background_monitor import collect_background_snapshot  # noqa: E402
from app.database import get_system_alert_settings  # noqa: E402
from app.network_ipv6 import STATE_FILE, collect_ipv6_snapshot  # noqa: E402
from app.reliability_alerts import build_alert_conditions  # noqa: E402
from app.system_status import collect_system_status  # noqa: E402
from app.thermal_guardian import (  # noqa: E402
    determine_thermal_level,
    get_thermal_policy,
    temperatures_are_recovered,
)


def python_view():
    snapshot = collect_background_snapshot(0.2)
    resources = snapshot["resources"]
    power = snapshot["power"]
    policy = get_thermal_policy()

    with tempfile.TemporaryDirectory() as directory:
        state = Path(directory) / "network-ipv6.json"

        if STATE_FILE.exists():
            shutil.copy(STATE_FILE, state)

        network = collect_ipv6_snapshot(state_path=state)

    conditions = build_alert_conditions(
        collect_system_status(),
        resources,
        power,
        get_system_alert_settings(),
        network=network,
    )
    battery = power["battery"]
    thermal = power["thermal"]
    charge = battery.get("charge_control", {})
    return {
        "cpu_usage_percent": resources["cpu"]["usage_percent"],
        "gpu_usage_percent": resources["gpu"]["usage_percent"],
        "storage_used_percent": resources["storage"].get("used_percent"),
        "running": sorted(
            service["id"]
            for service in resources["managed_services"]
            if service["running"]
        ),
        "battery": {
            "percentage": battery["percentage"],
            "temperature_c": battery["temperature_c"],
            "status": battery["status"],
            "plugged": battery["plugged"],
            "charger_present": battery.get("charger_present"),
            "acc_resume": (battery.get("acc_capacity") or {}).get("resume_percent"),
            "charge_control": (
                {
                    "driver": charge["driver"],
                    "current_limit_percent": charge["current_limit_percent"],
                }
                if charge.get("supported")
                else None
            ),
        },
        "thermal": {
            "severity": thermal["severity"],
            "cpu_temperature_c": thermal["cpu_temperature_c"],
            "gpu_temperature_c": thermal["gpu_temperature_c"],
            "skin_temperature_c": thermal["skin_temperature_c"],
        },
        "level": determine_thermal_level(policy, power),
        "recovered": temperatures_are_recovered(policy, power),
        "network": {
            "stable_global": network.get("stable_global", []),
            "advertised_dns": network.get("advertised_dns", []),
        },
        "conditions": sorted(condition["alert_key"] for condition in conditions),
    }


def rust_view(binary):
    output = subprocess.run(
        [binary, "agent-snapshot"],
        cwd=PROJECT_DIR,
        capture_output=True,
        check=True,
        text=True,
        timeout=60,
    ).stdout
    payload = json.loads(output)
    payload["conditions"] = sorted(
        condition["alert_key"] for condition in payload["conditions"]
    )
    payload["network"] = {
        "stable_global": (payload["network"] or {}).get("stable_global", []),
        "advertised_dns": (payload["network"] or {}).get("advertised_dns", []),
    }
    return payload


def close(tolerance):
    def compare(left, right):
        if left is None or right is None:
            return left is None and right is None
        return abs(left - right) <= tolerance

    return compare


def equal(left, right):
    return left == right


CHECKS = [
    (("battery", "percentage"), close(1)),
    (("battery", "status"), equal),
    (("battery", "plugged"), equal),
    (("battery", "charger_present"), equal),
    (("battery", "acc_resume"), close(0)),
    (("battery", "charge_control"), equal),
    (("battery", "temperature_c"), close(1.5)),
    (("thermal", "severity"), equal),
    (("thermal", "cpu_temperature_c"), close(3.0)),
    (("thermal", "gpu_temperature_c"), close(3.0)),
    (("thermal", "skin_temperature_c"), close(1.5)),
    (("storage_used_percent",), close(0.5)),
    (("running",), equal),
    (("level",), equal),
    (("recovered",), equal),
    (("network", "stable_global"), equal),
    (("network", "advertised_dns"), equal),
    (("conditions",), equal),
]
INFORMATIVE = [("cpu_usage_percent",), ("gpu_usage_percent",)]


def pick(payload, path):
    for key in path:
        payload = payload.get(key) if isinstance(payload, dict) else None
    return payload


def main():
    binary = sys.argv[1] if len(sys.argv) > 1 else str(
        PROJECT_DIR / "server" / "target" / "release" / "cloud-server"
    )
    python = python_view()
    rust = rust_view(binary)
    failures = 0

    for path, compare in CHECKS:
        left, right = pick(python, path), pick(rust, path)
        ok = compare(left, right)
        failures += not ok
        print(f"{'OK ' if ok else 'DIF'} {'.'.join(path):34} python={left!r} rust={right!r}")

    for path in INFORMATIVE:
        print(
            f"inf {'.'.join(path):34} python={pick(python, path)!r} "
            f"rust={pick(rust, path)!r}"
        )

    print("Rezultat:", "identic" if not failures else f"{failures} diferențe")
    return 1 if failures else 0


if __name__ == "__main__":
    raise SystemExit(main())
