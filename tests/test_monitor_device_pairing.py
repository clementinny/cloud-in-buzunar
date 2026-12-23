import io
import os
import sqlite3
import tempfile
import time
import unittest
from contextlib import closing
from datetime import datetime, timedelta, timezone
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch


class MonitorDevicePairingTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.temporary_home = tempfile.TemporaryDirectory()
        os.environ["HOME"] = cls.temporary_home.name
        os.environ["USERPROFILE"] = cls.temporary_home.name

        from app.database import create_user
        from app.main import app

        create_user(
            "monitor-admin",
            "correct-horse-battery",
            role="admin",
        )
        cls.app = app

    @classmethod
    def tearDownClass(cls):
        from app.monitor import SPEECH_ANALYSIS_QUEUE

        SPEECH_ANALYSIS_QUEUE.join()
        cls.temporary_home.cleanup()

    def test_single_use_pairing_code_authorizes_native_source(self):
        admin_client = self.app.test_client()
        login = admin_client.post(
            "/api/auth/login",
            json={
                "username": "monitor-admin",
                "password": "correct-horse-battery",
            },
        )
        self.assertEqual(login.status_code, 200)

        pairing_response = admin_client.post(
            "/api/monitor/devices/pairing-code"
        )
        self.assertEqual(pairing_response.status_code, 201)
        pairing_code = pairing_response.get_json()["code"]

        device_client = self.app.test_client()
        pair_response = device_client.post(
            "/api/monitor/devices/pair",
            json={
                "code": pairing_code,
                "device_name": "Test Android",
            },
        )
        self.assertEqual(pair_response.status_code, 201)
        token = pair_response.get_json()["token"]

        reused_code = device_client.post(
            "/api/monitor/devices/pair",
            json={
                "code": pairing_code,
                "device_name": "Second Android",
            },
        )
        self.assertEqual(reused_code.status_code, 401)

        source_id = "native-source-1234567890"
        arm_response = device_client.post(
            "/api/monitor/source/arm",
            headers={"Authorization": f"Bearer {token}"},
            json={
                "source_id": source_id,
                "camera_facing": "environment",
            },
        )
        self.assertEqual(arm_response.status_code, 201)

        camera_response = admin_client.post(
            "/api/monitor/control",
            json={
                "state": "live",
                "camera_facing": "user",
            },
        )
        self.assertEqual(camera_response.status_code, 200)
        self.assertEqual(
            camera_response.get_json()["camera_facing"],
            "user",
        )

        poll_response = device_client.post(
            "/api/monitor/source/poll",
            headers={"Authorization": f"Bearer {token}"},
            json={
                "source_id": source_id,
                "actual_state": "armed",
            },
        )
        self.assertEqual(poll_response.status_code, 200)
        self.assertEqual(
            poll_response.get_json()["camera_facing"],
            "user",
        )

        stop_live_response = admin_client.post(
            "/api/monitor/control",
            json={"state": "armed"},
        )
        self.assertEqual(stop_live_response.status_code, 200)

        recording_response = admin_client.post(
            "/api/monitor/recordings/control",
            json={
                "mode": "audio",
                "retention_hours": 120,
                "camera_facing": "environment",
            },
        )
        self.assertEqual(recording_response.status_code, 200)
        self.assertEqual(
            recording_response.get_json()["desired_mode"],
            "audio",
        )
        self.assertEqual(recording_response.get_json()["retention_hours"], 120)

        recording_poll = device_client.post(
            "/api/monitor/source/poll",
            headers={"Authorization": f"Bearer {token}"},
            json={
                "source_id": source_id,
                "actual_state": "armed",
                "recording_mode": "audio",
            },
        )
        self.assertEqual(recording_poll.status_code, 200)
        self.assertEqual(
            recording_poll.get_json()["recording_mode"],
            "audio",
        )
        self.assertEqual(
            recording_poll.get_json()["recording_camera_facing"],
            "environment",
        )

        live_while_recording_response = admin_client.post(
            "/api/monitor/control",
            json={
                "state": "live",
                "camera_facing": "user",
            },
        )
        self.assertEqual(live_while_recording_response.status_code, 200)

        live_poll = device_client.post(
            "/api/monitor/source/poll",
            headers={"Authorization": f"Bearer {token}"},
            json={
                "source_id": source_id,
                "actual_state": "armed",
                "recording_mode": "off",
            },
        )
        self.assertEqual(live_poll.status_code, 200)
        self.assertEqual(
            live_poll.get_json()["desired_state"],
            "live",
        )
        self.assertEqual(
            live_poll.get_json()["recording_mode"],
            "audio",
        )

        recording_end_ms = int(time.time() * 1000)
        recording_start_ms = recording_end_ms - 10 * 60 * 1000

        upload_response = device_client.post(
            "/api/monitor/recordings",
            headers={"Authorization": f"Bearer {token}"},
            data={
                "mode": "audio",
                "container": "webm",
                "camera_facing": "",
                "started_at_ms": str(recording_start_ms),
                "ended_at_ms": str(recording_end_ms),
                "recording": (
                    io.BytesIO(b"test-aac-segment"),
                    "segment.webm",
                ),
            },
            content_type="multipart/form-data",
        )
        self.assertEqual(upload_response.status_code, 201)
        recording_id = upload_response.get_json()["id"]

        recording_list = admin_client.get(
            "/api/monitor/recordings"
        )
        self.assertEqual(recording_list.status_code, 200)
        self.assertEqual(recording_list.get_json()["count"], 1)
        self.assertEqual(
            recording_list.get_json()["recordings"][0]["container"],
            "webm",
        )

        playback_response = admin_client.get(
            f"/api/monitor/recordings/{recording_id}"
        )
        self.assertEqual(playback_response.status_code, 200)
        self.assertEqual(
            playback_response.content_type,
            "audio/webm",
        )
        self.assertEqual(playback_response.data, b"test-aac-segment")
        playback_response.close()

        range_response = admin_client.get(
            f"/api/monitor/recordings/{recording_id}",
            headers={"Range": "bytes=0-3"},
        )
        self.assertEqual(range_response.status_code, 206)
        self.assertEqual(range_response.data, b"test")
        self.assertEqual(
            range_response.headers["Content-Range"],
            "bytes 0-3/16",
        )
        range_response.close()

        browser_response = admin_client.get(
            f"/api/monitor/recordings/{recording_id}?browser=1"
        )
        self.assertEqual(browser_response.status_code, 200)
        self.assertEqual(browser_response.content_type, "audio/webm")
        self.assertEqual(browser_response.data, b"test-aac-segment")
        browser_response.close()

        with (
            patch(
                "app.monitor.speech_analysis_available",
                return_value=True,
            ),
            patch("app.monitor.schedule_speech_analysis") as schedule,
        ):
            reanalyze_response = admin_client.post(
                f"/api/monitor/recordings/{recording_id}"
                "/speech/reanalyze"
            )

        self.assertEqual(reanalyze_response.status_code, 202)
        self.assertEqual(
            reanalyze_response.get_json()["speech_status"],
            "pending",
        )
        schedule.assert_called_once()

        rejected_response = device_client.post(
            "/api/monitor/source/poll",
            headers={"Authorization": "Bearer invalid-token"},
            json={
                "source_id": source_id,
                "actual_state": "armed",
            },
        )
        self.assertEqual(rejected_response.status_code, 401)

    def test_prepares_android_audio_for_browser_playback(self):
        from app.monitor import (
            MONITOR_BROWSER_AUDIO_DIR,
            MONITOR_RECORDING_DIR,
            browser_audio_path,
        )

        source_path = MONITOR_RECORDING_DIR / "browser-source.m4a"
        cached_path = MONITOR_BROWSER_AUDIO_DIR / "987654.webm"
        source_path.write_bytes(b"android-m4a")
        cached_path.unlink(missing_ok=True)
        command = []

        def encode_audio(arguments, **_kwargs):
            command.extend(arguments)
            Path(arguments[-1]).write_bytes(b"normalized-webm")
            return SimpleNamespace(returncode=0, stderr="")

        try:
            with (
                patch(
                    "app.monitor.shutil.which",
                    return_value="/usr/bin/ffmpeg",
                ),
                patch(
                    "app.monitor.subprocess.run",
                    side_effect=encode_audio,
                ),
            ):
                result = browser_audio_path(
                    {"id": 987654, "container": "mp4"},
                    source_path,
                )

            self.assertEqual(result, cached_path)
            self.assertEqual(result.read_bytes(), b"normalized-webm")
            self.assertIn("libopus", command)
            audio_filter = command[command.index("-af") + 1]
            self.assertIn(
                "aresample=16000:async=1:first_pts=0",
                audio_filter,
            )
        finally:
            source_path.unlink(missing_ok=True)
            cached_path.unlink(missing_ok=True)

    def test_speaker_requires_a_paired_source_and_stops_cleanly(self):
        admin = self.app.test_client()
        self.assertEqual(admin.post("/api/auth/login", json={
            "username": "monitor-admin",
            "password": "correct-horse-battery",
        }).status_code, 200)
        device = self.app.test_client()
        control = {"state": "live", "speaker_only": True}
        self.assertEqual(device.post("/api/monitor/control", json=control).status_code, 401)
        code = admin.post("/api/monitor/devices/pairing-code").get_json()["code"]
        token = device.post("/api/monitor/devices/pair", json={
            "code": code,
            "device_name": "A70",
        }).get_json()["token"]
        headers = {"Authorization": f"Bearer {token}"}
        source_id = "speaker-source-test-device"
        arm = {"source_id": source_id, "camera_facing": "environment"}
        self.assertEqual(device.post(
            "/api/monitor/source/arm", headers=headers, json=arm,
        ).status_code, 201)
        self.assertEqual(admin.post("/api/monitor/control", json=control).status_code, 409)
        self.assertEqual(device.post(
            "/api/monitor/source/arm", headers=headers,
            json={**arm, "speaker_supported": True},
        ).status_code, 201)
        self.assertEqual(admin.post("/api/monitor/control", json=control).status_code, 200)
        status = admin.get("/api/monitor/status").get_json()
        self.assertTrue(status["speaker_only"])
        self.assertTrue(status["speaker_supported"])
        self.assertEqual(admin.post(
            "/api/monitor/control", json={"state": "live"},
        ).status_code, 409)
        poll = device.post("/api/monitor/source/poll", headers=headers, json={
            "source_id": source_id, "actual_state": "armed",
        }).get_json()
        self.assertTrue(poll["speaker_only"])
        session_id = "speaker-live-test-session"
        self.assertEqual(device.post("/api/monitor/offer", headers=headers, json={
            "session_id": session_id,
            "offer": {"type": "offer", "sdp": "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=recvonly\r\n"},
        }).status_code, 201)
        stopped = device.delete(
            f"/api/monitor/session/{session_id}?speaker_source_id={source_id}",
            headers=headers,
        ).get_json()
        self.assertTrue(stopped["stopped"])
        status = admin.get("/api/monitor/status").get_json()
        self.assertFalse(status["speaker_only"])
        self.assertEqual(status["desired_state"], "armed")

    def test_unwatched_live_returns_to_recording(self):
        from app.database import DATABASE_PATH

        admin, device = self.app.test_client(), self.app.test_client()

        def send(method, path, body, client):
            headers = {"Authorization": f"Bearer {token}"} if client is device else {}
            response = client.open(path, method=method, json=body, headers=headers)
            self.assertIn(response.status_code, (200, 201), response.get_data(as_text=True))
            return response.get_json()

        token = ""
        send("POST", "/api/auth/login",
             {"username": "monitor-admin", "password": "correct-horse-battery"}, admin)
        code = send("POST", "/api/monitor/devices/pairing-code", {}, admin)["code"]
        token = send("POST", "/api/monitor/devices/pair", {"code": code, "device_name": "A70"}, device)["token"]
        source = "unwatched-live-test-source"
        session = "unwatched-live-test-session"
        offer = {"session_id": session, "offer": {"type": "offer", "sdp": "v=0\r\n"}}
        poll = {"source_id": source, "actual_state": "live"}
        old = (datetime.now(timezone.utc) - timedelta(seconds=31)).isoformat()

        def age_session():
            with closing(sqlite3.connect(DATABASE_PATH)) as db, db:
                db.execute("UPDATE monitor_sessions SET created_at = ?", (old,))

        send("POST", "/api/monitor/source/arm", {"source_id": source, "camera_facing": "user"}, device)
        send("POST", "/api/monitor/recordings/control",
             {"mode": "video", "camera_facing": "user", "retention_hours": 24}, admin)
        send("POST", "/api/monitor/control", {"state": "live"}, admin)
        send("POST", "/api/monitor/offer", offer, device)
        self.assertEqual(send("POST", "/api/monitor/source/poll", poll, device)["desired_state"], "live")

        # Un browser conectat ține transmisia pornită oricât de veche ar fi.
        send("POST", "/api/monitor/answer",
             {"session_id": session, "answer": {"type": "answer", "sdp": "v=0\r\n"}}, admin)
        age_session()
        self.assertEqual(send("POST", "/api/monitor/source/poll", poll, device)["desired_state"], "live")

        # Fără browser, telefonul primește înapoi comanda de înregistrare.
        send("POST", "/api/monitor/offer", offer, device)
        age_session()
        reply = send("POST", "/api/monitor/source/poll", poll, device)
        self.assertEqual((reply["desired_state"], reply["recording_mode"]), ("armed", "video"))
        self.assertFalse(send("POST", "/api/monitor/heartbeat", {"session_id": session}, device)["active"])


if __name__ == "__main__":
    unittest.main()
