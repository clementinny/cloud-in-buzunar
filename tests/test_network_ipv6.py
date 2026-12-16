import importlib
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path


IP_OUTPUT = """29: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500 state UP qlen 3000
    inet6 2a0a:aaaa:1:fd00:1a2b:3c4d:5e6f:7081/64 scope global temporary dynamic
       valid_lft 604700sec preferred_lft 85920sec
    inet6 2a0a:aaaa:1:fd00:1211:22ff:fe33:4455/64 scope global dynamic mngtmpaddr
       valid_lft 2591900sec preferred_lft 604700sec
    inet6 fe80::1211:22ff:fe33:4455/64 scope link
       valid_lft forever preferred_lft forever
"""

IP_OUTPUT_DEPRECATED = """29: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500
    inet6 2a0a:aaaa:2:5800:1211:22ff:fe33:4455/64 scope global deprecated dynamic mngtmpaddr
       valid_lft 200sec preferred_lft 0sec
    inet6 fe80::1211:22ff:fe33:4455/64 scope link
       valid_lft forever preferred_lft forever
"""

IP_OUTPUT_LINK_ONLY = """29: wlan0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500
    inet6 fe80::1211:22ff:fe33:4455/64 scope link
       valid_lft forever preferred_lft forever
"""


def dumpsys(dns_servers):
    return (
        "  NetworkAgentInfo{ ni{[type: VPN[]]}  lp{{InterfaceName: tun0 "
        "LinkAddresses: [ 100.64.0.10/32,fd7a:115c:a1e0::10/128 ] "
        "DnsAddresses: [ /100.100.100.100,/fd7a:115c:a1e0::53 ] "
        "Domains: tail.ts.net MTU: 1280 }}\n"
        "  NetworkAgentInfo{ ni{[type: WIFI[]]}  lp{{InterfaceName: wlan0 "
        "LinkAddresses: [ fe80::1211:22ff:fe33:4455/64,192.168.1.10/24 ] "
        f"DnsAddresses: [ {dns_servers} ] Domains: null MTU: 0 }}}}\n"
    )


CURRENT = "2a0a:aaaa:1:fd00:1211:22ff:fe33:4455"
OLD = "2a0a:aaaa:2:5800:1211:22ff:fe33:4455"
PUBLIC = "2a10:50c0::ad1:ff"


class NetworkIpv6Test(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary_directory = tempfile.TemporaryDirectory()
        cls.original_home = os.environ.get("HOME")
        cls.original_userprofile = os.environ.get("USERPROFILE")
        os.environ["HOME"] = cls.temporary_directory.name
        os.environ["USERPROFILE"] = cls.temporary_directory.name

        for module_name in list(sys.modules):
            if module_name == "app" or module_name.startswith("app."):
                del sys.modules[module_name]

        cls.network = importlib.import_module("app.network_ipv6")
        cls.database = importlib.import_module("app.database")
        cls.database.initialize_database()
        cls.alerts = importlib.import_module("app.reliability_alerts")

    @classmethod
    def tearDownClass(cls):
        for name, value in (
            ("HOME", cls.original_home),
            ("USERPROFILE", cls.original_userprofile),
        ):
            if value is None:
                os.environ.pop(name, None)
            else:
                os.environ[name] = value

        cls.temporary_directory.cleanup()

    def setUp(self):
        self.state_directory = tempfile.TemporaryDirectory()
        self.state_path = Path(self.state_directory.name) / "network-ipv6.json"

    def tearDown(self):
        self.state_directory.cleanup()

    def snapshot(self, ip_output, dns_servers, last=None):
        if last is not None:
            self.state_path.write_text(
                json.dumps({"last_stable_global": last}),
                encoding="utf-8",
            )

        return self.network.collect_ipv6_snapshot(
            read_addresses=lambda interface: ip_output,
            read_link_properties=lambda: dumpsys(dns_servers),
            state_path=self.state_path,
        )

    def keys(self, snapshot):
        return {
            condition[0]
            for condition in self.network.build_ipv6_conditions(snapshot)
        }

    def test_parse_interface_addresses_reads_flags(self):
        addresses = self.network.parse_interface_addresses(IP_OUTPUT)
        by_address = {item["address"]: item for item in addresses}

        self.assertEqual(len(addresses), 3)
        self.assertTrue(
            by_address["2a0a:aaaa:1:fd00:1a2b:3c4d:5e6f:7081"]["temporary"]
        )
        self.assertFalse(by_address[CURRENT]["temporary"])
        self.assertTrue(by_address[CURRENT]["global"])
        self.assertTrue(by_address["fe80::1211:22ff:fe33:4455"]["link_local"])
        self.assertEqual(
            self.network.stable_global_addresses(addresses),
            [CURRENT],
        )

        deprecated = self.network.parse_interface_addresses(IP_OUTPUT_DEPRECATED)
        self.assertTrue(deprecated[0]["deprecated"])
        self.assertEqual(self.network.stable_global_addresses(deprecated), [])

    def test_parse_advertised_dns_only_for_interface(self):
        text = dumpsys(f"/{CURRENT},/{PUBLIC},/192.168.1.10,/94.140.14.14")

        self.assertEqual(
            self.network.parse_advertised_dns(text, "wlan0"),
            [CURRENT, PUBLIC],
        )
        self.assertEqual(
            self.network.parse_advertised_dns(text, "tun0"),
            ["fd7a:115c:a1e0::53"],
        )
        self.assertEqual(self.network.parse_advertised_dns(text, "eth0"), [])

    def test_stale_dns_with_old_prefix_raises_alert(self):
        snapshot = self.snapshot(IP_OUTPUT, f"/{OLD},/{PUBLIC},/192.168.1.10")

        conditions = self.network.build_ipv6_conditions(snapshot)

        self.assertEqual([item[0] for item in conditions], ["network:ipv6-dns-stale"])
        self.assertIn(OLD, conditions[0][3])
        self.assertIn(CURRENT, conditions[0][3])

    def test_current_or_public_dns_raises_no_alert(self):
        self.assertEqual(
            self.keys(self.snapshot(IP_OUTPUT, f"/{CURRENT},/{PUBLIC}")),
            set(),
        )
        self.assertEqual(
            self.keys(self.snapshot(IP_OUTPUT, f"/{PUBLIC},/192.168.1.10")),
            set(),
        )

    def test_missing_ipv6_needs_history(self):
        self.assertEqual(
            self.keys(self.snapshot(IP_OUTPUT_LINK_ONLY, "/192.168.1.10")),
            set(),
        )
        self.assertEqual(
            self.keys(
                self.snapshot(
                    IP_OUTPUT_LINK_ONLY,
                    "/192.168.1.10",
                    last=CURRENT,
                )
            ),
            {"network:ipv6-missing"},
        )
        self.assertEqual(
            self.keys(
                self.snapshot(
                    IP_OUTPUT_DEPRECATED,
                    f"/{OLD}",
                    last=OLD,
                )
            ),
            {"network:ipv6-missing"},
        )

    def test_stale_and_missing_together_when_prefix_lost(self):
        snapshot = self.snapshot(IP_OUTPUT_LINK_ONLY, f"/{OLD}", last=OLD)

        self.assertEqual(
            self.keys(snapshot),
            {"network:ipv6-dns-stale", "network:ipv6-missing"},
        )

    def test_collect_writes_state_on_change(self):
        snapshot = self.snapshot(IP_OUTPUT, f"/{CURRENT}", last=OLD)
        state = json.loads(self.state_path.read_text(encoding="utf-8"))

        self.assertTrue(snapshot["available"])
        self.assertEqual(snapshot["last_stable_global"], OLD)
        self.assertEqual(state["last_stable_global"], CURRENT)
        self.assertEqual(state["previous_stable_global"], OLD)
        self.assertIn("changed_at", state)

    def test_collect_never_raises(self):
        def failing_addresses(interface):
            raise OSError("ip lipsă")

        def failing_link_properties():
            raise RuntimeError("su refuzat")

        unavailable = self.network.collect_ipv6_snapshot(
            read_addresses=failing_addresses,
            read_link_properties=failing_link_properties,
            state_path=self.state_path,
        )
        partial = self.network.collect_ipv6_snapshot(
            read_addresses=lambda interface: IP_OUTPUT,
            read_link_properties=failing_link_properties,
            state_path=self.state_path,
        )

        self.assertFalse(unavailable["available"])
        self.assertEqual(self.network.build_ipv6_conditions(unavailable), [])
        self.assertTrue(partial["available"])
        self.assertEqual(partial["advertised_dns"], [])
        self.assertIsNotNone(partial["error"])
        self.assertEqual(self.network.build_ipv6_conditions(partial), [])

    def test_alert_builder_respects_alert_server_setting(self):
        settings = self.database.get_system_alert_settings()
        snapshot = self.snapshot(IP_OUTPUT, f"/{OLD}")

        conditions = self.alerts.build_alert_conditions(
            {"services": []},
            {},
            {},
            settings,
            network=snapshot,
        )
        disabled = self.alerts.build_alert_conditions(
            {"services": []},
            {},
            {},
            {**settings, "alert_server": False},
            network=snapshot,
        )

        self.assertEqual(
            [(item["alert_key"], item["category"]) for item in conditions],
            [("network:ipv6-dns-stale", "network")],
        )
        self.assertEqual(disabled, [])


if __name__ == "__main__":
    unittest.main()
