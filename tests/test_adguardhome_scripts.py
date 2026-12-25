import os
import subprocess
import tempfile
import unittest
from pathlib import Path


PROJECT_DIR = Path(__file__).resolve().parents[1]
INSTALLER = PROJECT_DIR / "scripts" / "install-adguardhome.sh"
MANAGER = PROJECT_DIR / "scripts" / "cloud-adguardhome.sh"
SERVICES = PROJECT_DIR / "scripts" / "cloud-services.sh"


class AdGuardHomeScriptTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.installer = INSTALLER.read_text(encoding="utf-8")
        cls.manager = MANAGER.read_text(encoding="utf-8")
        cls.services = SERVICES.read_text(encoding="utf-8")

    def test_installer_pins_official_arm64_release_and_checksum(self):
        self.assertIn('ADGUARD_VERSION="v0.107.79"', self.installer)
        self.assertIn("AdguardTeam/AdGuardHome/releases/download", self.installer)
        self.assertIn(
            'ADGUARD_SHA256="3f7893c18e8aaadc456d0452839190561c306ca95175a2254958be80a769c1ae"',
            self.installer,
        )
        self.assertIn("sha256sum --check --status", self.installer)
        self.assertIn("--proto '=https'", self.installer)

    def test_installer_accepts_both_official_archive_layouts(self):
        self.assertIn(
            '"$extracted_dir/AdGuardHome/AdGuardHome"',
            self.installer,
        )
        self.assertIn(
            '"$extracted_dir/AdGuardHome"',
            self.installer,
        )
        self.assertIn(
            '"$release_dir/AdGuardHome.sig"',
            self.installer,
        )

    def test_dns_process_is_unprivileged_after_root_bootstrap(self):
        self.assertIn('DNS_PORT=1053', self.installer)
        self.assertIn('ADGUARD_DNS_PORT=1053', self.manager)
        self.assertNotIn('DNS_PORT=5353', self.installer)
        start_section = self.manager.split("start_service()", 1)[1].split(
            "stop_process()",
            1,
        )[0]
        self.assertIn('nohup "$BINARY"', start_section)
        self.assertNotIn("su -c", start_section)
        self.assertIn("start_bootstrap()", self.manager)
        self.assertIn("finalize_setup()", self.manager)
        self.assertIn('su -c "$root_script"', self.manager)
        self.assertIn('chown -R %q:%q %q', self.manager)
        self.assertIn('finalize) finalize_setup', self.manager)
        self.assertIn('disable_android_arp_source', self.manager)
        self.assertIn("arp:[[:space:]]*true", self.manager)
        self.assertIn('CA_CERT_FILE=', self.manager)
        self.assertIn('SSL_CERT_FILE="$CA_CERT_FILE" nohup', self.manager)
        self.assertIn("--dport 53", self.manager)
        self.assertIn("--to-ports $ADGUARD_DNS_PORT", self.manager)
        self.assertIn("for protocol in udp tcp", self.manager)
        self.assertIn("for firewall in iptables ip6tables", self.manager)
        self.assertIn("Redirecționare DNS \\$family", self.manager)

    def test_service_supervisor_starts_and_monitors_adguardhome(self):
        self.assertIn("START_ADGUARDHOME=false", self.services)
        self.assertIn("start_adguardhome || true", self.services)
        self.assertIn("adguardhome_is_healthy", self.services)
        self.assertIn("restart_adguardhome || true", self.services)
        self.assertIn("adguardhome-start)", self.services)
        self.assertIn("adguardhome-stop)", self.services)


    @unittest.skipUnless(os.name == "posix", "needs bash")
    def test_one_name_leads_home_or_through_the_vpn(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            config = root / "data/adguardhome/config/AdGuardHome.yaml"
            binary = root / "data/adguardhome/app/AdGuardHome"
            for path in (config, binary, root / "bin/su", root / "bin/curl"):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("#!/bin/sh\nexit 0\n")
                path.chmod(0o700)
            (root / "data/adguardhome/adguardhome.env").write_text("ADGUARD_DNS_PORT=1053\n")
            config.write_text("dns:\n  port: 1053\nuser_rules: []\ndhcp:\n  enabled: false\n")
            environment = {
                **os.environ, "CLOUD_DATA_DIR": str(root / "data"), "SSL_CERT_FILE": str(binary),
                "PATH": f"{root / 'bin'}{os.pathsep}{os.environ['PATH']}",
            }

            def name(*arguments):
                return subprocess.run(
                    ["bash", str(MANAGER), "name", *arguments],
                    capture_output=True, env=environment, text=True, timeout=20,
                )

            for lan in ("192.0.2.7", "192.0.2.8"):
                result = name("cloud.home", lan, "100.64.0.9")
                self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(name("other.home", "192.0.2.9").returncode, 0)
            expected = (
                "dns:\n  port: 1053\nuser_rules:\n"
                "  - '|other.home^$dnsrewrite=NOERROR;A;192.0.2.9'\n"
                "  - '|cloud.home^$dnsrewrite=NOERROR;A;100.64.0.9,client=100.64.0.0/10'\n"
                "  - '|cloud.home^$dnsrewrite=NOERROR;A;192.0.2.8,client=~100.64.0.0/10'\n"
                "dhcp:\n  enabled: false\n"
            )
            self.assertEqual(config.read_text(), expected)
            for wrong in (("cloud", "192.0.2.7"), ("a'b.home", "192.0.2.7"), ("cloud.home", "x")):
                self.assertNotEqual(name(*wrong).returncode, 0)
            self.assertEqual(config.read_text(), expected)


if __name__ == "__main__":
    unittest.main()
