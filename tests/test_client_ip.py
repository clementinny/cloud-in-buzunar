import importlib
import os
import sys
import tempfile
import unittest


class ClientAddressTest(unittest.TestCase):
    """Limita de login se aplică pe adresa reală a clientului, transmisă de Caddy."""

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

        cls.database = importlib.import_module("app.database")
        cls.database.initialize_database()
        cls.database.create_user("admin", "test-password-1234", role="admin")
        cls.main = importlib.import_module("app.main")
        cls.client = cls.main.app.test_client()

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
        connection = self.database.open_database()

        try:
            connection.execute("DELETE FROM login_attempts")
            connection.commit()
        finally:
            connection.close()

    def login(self, password, forwarded=None, remote="127.0.0.1"):
        headers = {"X-Forwarded-For": forwarded} if forwarded is not None else {}
        return self.client.post(
            "/api/auth/login",
            json={"username": "admin", "password": password},
            headers=headers,
            environ_base={"REMOTE_ADDR": remote},
        )

    def recorded_addresses(self):
        connection = self.database.open_database()

        try:
            return [
                row["ip_address"]
                for row in connection.execute(
                    "SELECT ip_address FROM login_attempts ORDER BY id"
                )
            ]
        finally:
            connection.close()

    def test_failures_from_one_client_do_not_block_another(self):
        for _ in range(5):
            self.assertEqual(self.login("gresit", "192.0.2.10").status_code, 401)

        self.assertEqual(self.login("test-password-1234", "192.0.2.10").status_code, 429)
        self.assertEqual(self.login("test-password-1234", "192.0.2.20").status_code, 200)

    def test_last_forwarded_value_is_used(self):
        self.login("gresit", "10.9.9.9, 2001:db8::5")
        self.login("gresit")

        self.assertEqual(self.recorded_addresses(), ["2001:db8::5", "127.0.0.1"])

    def test_header_from_non_local_client_is_ignored(self):
        self.login("gresit", "192.0.2.99", remote="198.51.100.50")

        self.assertEqual(self.recorded_addresses(), ["198.51.100.50"])


if __name__ == "__main__":
    unittest.main()
