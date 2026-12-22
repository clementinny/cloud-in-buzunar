"""Verifică dacă DNS-ul IPv6 anunțat de router mai indică adresa A70.

Prefixul IPv6 DIGI se poate schimba la reconectarea PPPoE. Routerul păstrează
însă DNS-ul IPv6 setat manual, deci clienții ar întreba o adresă inexistentă.
Identificatorul de interfață (ultimii 64 de biți) al A70 rămâne același, așa că
o adresă anunțată cu acest identificator, dar cu alt prefix, este învechită.
"""

import ipaddress
import json
import os
import re
import shutil
import subprocess
import tempfile
from datetime import datetime, timezone
from pathlib import Path


LAN_INTERFACE = os.environ.get("CLOUD_LAN_INTERFACE", "wlan0")
DATA_DIR = Path(
    os.environ.get("CLOUD_DATA_DIR", Path.home() / "cloud-in-buzunar-data")
)
STATE_FILE = DATA_DIR / "runtime" / "network-ipv6.json"
COMMAND_TIMEOUT_SECONDS = 8
INTERFACE_ID_MASK = (1 << 64) - 1
LINK_PROPERTIES_PATTERN = re.compile(
    r"InterfaceName: (?P<interface>\S+) LinkAddresses: \[(?P<addresses>[^\]]*)\]"
    r"(?:(?!InterfaceName:).)*?DnsAddresses: \[(?P<dns>[^\]]*)\]",
    re.DOTALL,
)


def parse_interface_addresses(text):
    """Parsează `ip -6 addr show dev IFACE` și întoarce adresele IPv6."""
    addresses = []

    for line in text.splitlines():
        parts = line.split()

        if len(parts) < 2 or parts[0] != "inet6":
            continue

        try:
            interface = ipaddress.IPv6Interface(parts[1])
        except ValueError:
            continue

        flags = set(parts[2:])
        addresses.append(
            {
                "address": str(interface.ip),
                "link_local": interface.ip.is_link_local,
                "global": interface.ip.is_global,
                "temporary": "temporary" in flags,
                "deprecated": "deprecated" in flags,
            }
        )

    return addresses


def parse_advertised_dns(text, interface=LAN_INTERFACE):
    """Extrage serverele DNS IPv6 din `dumpsys connectivity` pentru interfață."""
    for match in LINK_PROPERTIES_PATTERN.finditer(text):
        if match.group("interface") != interface:
            continue

        servers = []

        for item in match.group("dns").split(","):
            candidate = item.strip().lstrip("/")

            try:
                address = ipaddress.ip_address(candidate)
            except ValueError:
                continue

            if address.version == 6 and str(address) not in servers:
                servers.append(str(address))

        return servers

    return []


def interface_identifier(address):
    return int(ipaddress.IPv6Address(address)) & INTERFACE_ID_MASK


def own_interface_identifiers(addresses):
    """Identificatori stabili: link-local și adrese globale netemporare."""
    return {
        interface_identifier(item["address"])
        for item in addresses
        if item["link_local"] or (item["global"] and not item["temporary"])
    }


def stable_global_addresses(addresses):
    return [
        item["address"]
        for item in addresses
        if item["global"] and not item["temporary"] and not item["deprecated"]
    ]


def read_state(path=STATE_FILE):
    try:
        with open(path, encoding="utf-8") as handle:
            payload = json.load(handle)
    except (OSError, ValueError):
        return {}

    return payload if isinstance(payload, dict) else {}


def write_state(payload, path=STATE_FILE):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    descriptor, temporary_path = tempfile.mkstemp(
        dir=path.parent,
        prefix=".network-ipv6.",
    )

    try:
        with os.fdopen(descriptor, "w", encoding="utf-8") as handle:
            json.dump(payload, handle, indent=2, sort_keys=True)
        os.chmod(temporary_path, 0o600)
        os.replace(temporary_path, path)
    except OSError:
        try:
            os.unlink(temporary_path)
        except OSError:
            pass
        raise


def _run(command):
    result = subprocess.run(
        command,
        capture_output=True,
        check=False,
        text=True,
        timeout=COMMAND_TIMEOUT_SECONDS,
    )

    if result.returncode != 0:
        raise OSError(f"The command {command[0]} failed.")

    return result.stdout


def _read_interface_addresses(interface):
    ip_command = shutil.which("ip")

    if not ip_command:
        raise OSError("The ip command is missing.")

    return _run([ip_command, "-6", "addr", "show", "dev", interface])


def _read_link_properties():
    from app.device_power import run_root_shell

    return run_root_shell("dumpsys connectivity", timeout=COMMAND_TIMEOUT_SECONDS)


def collect_ipv6_snapshot(
    interface=LAN_INTERFACE,
    read_addresses=None,
    read_link_properties=None,
    state_path=STATE_FILE,
    now=None,
):
    """Colectează adresele A70 și DNS-ul IPv6 anunțat; nu aruncă excepții."""
    read_addresses = read_addresses or _read_interface_addresses
    read_link_properties = read_link_properties or _read_link_properties
    snapshot = {
        "available": False,
        "interface": interface,
        "addresses": [],
        "stable_global": [],
        "advertised_dns": [],
        "last_stable_global": None,
        "error": None,
    }

    try:
        addresses = parse_interface_addresses(read_addresses(interface))
    except Exception as error:  # noqa: BLE001 - alertele nu trebuie să cadă
        snapshot["error"] = f"The IPv6 addresses could not be read: {error}"
        return snapshot

    snapshot["addresses"] = addresses
    snapshot["stable_global"] = stable_global_addresses(addresses)

    try:
        snapshot["advertised_dns"] = parse_advertised_dns(
            read_link_properties(),
            interface,
        )
    except Exception as error:  # noqa: BLE001
        snapshot["error"] = f"The announced DNS could not be read: {error}"

    state = read_state(state_path)
    snapshot["last_stable_global"] = state.get("last_stable_global")

    if snapshot["stable_global"]:
        current = snapshot["stable_global"][0]

        if current != state.get("last_stable_global"):
            try:
                write_state(
                    {
                        "last_stable_global": current,
                        "previous_stable_global": state.get("last_stable_global"),
                        "changed_at": (
                            now or datetime.now(timezone.utc)
                        ).isoformat(),
                    },
                    state_path,
                )
            except OSError as error:
                snapshot["error"] = f"The IPv6 state could not be saved: {error}"

    snapshot["available"] = True
    return snapshot


def build_ipv6_conditions(snapshot):
    """Întoarce tupluri (cheie, severitate, titlu, mesaj) pentru alerte."""
    if not snapshot or not snapshot.get("available"):
        return []

    addresses = snapshot.get("addresses", [])
    stable = snapshot.get("stable_global", [])
    current_text = ", ".join(stable) if stable else "no global IPv6 address"
    own_ids = own_interface_identifiers(addresses)
    own_global = {item["address"] for item in addresses if item["global"]}
    conditions = []

    stale = [
        server
        for server in snapshot.get("advertised_dns", [])
        if ipaddress.IPv6Address(server).is_global
        and interface_identifier(server) in own_ids
        and server not in own_global
    ]

    if stale:
        conditions.append(
            (
                "network:ipv6-dns-stale",
                "warning",
                "The IPv6 DNS in the router is outdated",
                (
                    f"The router announces IPv6 DNS {', '.join(stale)}, but the A70 "
                    f"now has {current_text}. Update the primary DNS in the router, "
                    "under Advanced → IPv6."
                ),
            )
        )

    last = snapshot.get("last_stable_global")

    if not stable and last:
        conditions.append(
            (
                "network:ipv6-missing",
                "warning",
                "IPv6 unavailable on the A70",
                (
                    f"{snapshot.get('interface', LAN_INTERFACE)} no longer has a "
                    f"global IPv6 address (last: {last}). Check in the router "
                    "under Advanced → IPv6: WAN “Connected” and LAN prefix."
                ),
            )
        )

    return conditions
