from __future__ import annotations

import ctypes
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
import unittest
from unittest.mock import Mock

SDK_SRC = Path(__file__).resolve().parents[1] / "src"
if str(SDK_SRC) not in sys.path:
    sys.path.insert(0, str(SDK_SRC))

from aether_client import (  # noqa: E402
    AetherConnectTarget,
    AetherConnectionState,
    AetherMultiWindowClient,
    AetherStreamSlot,
    AetherStreamState,
    AsciiKeyToHidMapper,
)


class ModelAndHidTests(unittest.TestCase):
    def test_connect_target_encodes_priority_relays_and_tokens(self) -> None:
        shared = AetherConnectTarget(
            host_id="peer-1",
            relay_url="https://primary.example.com",
            relay_token="shared-tok",
            backup_relay_urls=("https://backup.example.com", "https://primary.example.com"),
        )
        self.assertEqual(
            shared.effective_relay_url_spec(),
            "https://primary.example.com,https://backup.example.com",
        )
        self.assertEqual(shared.effective_relay_token_spec(), "shared-tok")

        distinct = AetherConnectTarget(
            host_id="peer-1",
            relay_url="https://primary.example.com",
            relay_token="tok-primary",
            backup_relay_urls=("https://backup1.example.com", "https://backup2.example.com"),
            backup_relay_tokens=("tok-backup1", ""),
        )
        self.assertEqual(distinct.effective_relay_token_spec(), "tok-primary,tok-backup1,")

        # Duplicate / blank / case-variant / multi-URL relay alignment edge cases.
        dup_backup = AetherConnectTarget(
            host_id="peer-1",
            relay_url="https://primary.example.com",
            relay_token="tok-p",
            backup_relay_urls=("https://PRIMARY.example.com", "", "https://backup.example.com"),
            backup_relay_tokens=("tok-dup", "tok-blank", "tok-b"),
        )
        self.assertEqual(
            dup_backup.effective_relay_url_spec(),
            "https://primary.example.com,https://backup.example.com",
        )
        self.assertEqual(dup_backup.effective_relay_token_spec(), "tok-p,tok-b")

        blank_primary = AetherConnectTarget(
            host_id="peer-1",
            relay_url="",
            relay_token="",
            backup_relay_urls=("https://b1.example.com", "https://b2.example.com"),
            backup_relay_tokens=("t1", "t2"),
        )
        self.assertEqual(
            blank_primary.effective_relay_url_spec(),
            "https://b1.example.com,https://b2.example.com",
        )
        self.assertEqual(blank_primary.effective_relay_token_spec(), "t1,t2")

        multi_primary = AetherConnectTarget(
            host_id="peer-1",
            relay_url="https://p.example.com,https://b1.example.com",
            relay_token="tok-p",
            backup_relay_urls=("https://b2.example.com",),
            backup_relay_tokens=("tok-b2",),
        )
        self.assertEqual(
            multi_primary.effective_relay_url_spec(),
            "https://p.example.com,https://b1.example.com,https://b2.example.com",
        )
        self.assertEqual(multi_primary.effective_relay_token_spec(), "tok-p,tok-p,tok-b2")

    def test_relay_credentials_follow_original_slots(self) -> None:
        target = AetherConnectTarget(
            host_id="peer-1",
            relay_url="p,,b;P\r\nc",
            relay_token="main,unused,,duplicate\r\nthird",
        )
        self.assertEqual(target.effective_relay_url_spec(), "p,b,c")
        self.assertEqual(target.effective_relay_token_spec(), "main,,third")
        sole = AetherConnectTarget(host_id="peer-1", relay_url=",b", relay_token="skip,second")
        self.assertEqual(sole.effective_relay_token_spec(), "second")
        trailing = AetherConnectTarget(host_id="peer-1", relay_url=",b,c", relay_token="skip,second,")
        self.assertEqual(trailing.effective_relay_token_spec(), "second,")
        empty = AetherConnectTarget(host_id="peer-1", relay_url="", relay_token="skip,second")
        self.assertEqual(empty.effective_relay_token_spec(), "")

    def test_relay_dedup_keeps_case_sensitive_paths_queries_and_tokens(self) -> None:
        upper = "https://relay.example.com/A?route=X"
        lower = "https://relay.example.com/a?route=X"
        query = "https://relay.example.com/A?route=x"
        target = AetherConnectTarget(
            "peer",
            relay_url=f"{upper},{lower}",
            relay_token="first,second",
            backup_relay_urls=("HTTPS://RELAY.example.com/A?route=X", query),
            backup_relay_tokens=("duplicate", "third"),
        )
        self.assertEqual(target.effective_relay_url_spec(), f"{upper},{lower},{query}")
        self.assertEqual(target.effective_relay_token_spec(), "first,second,third")

    def test_only_a_bare_token_is_shared(self) -> None:
        for raw, expected in (
            (" shared ", "shared"),
            ("first,second", "first,second,"),
            ("first,,third", "first,,third"),
            ("\r\nsecond\r\n", ",second,"),
            ("first\r\n", "first,,"),
            ("same;same;same", "same,same,same"),
        ):
            with self.subTest(raw=raw):
                target = AetherConnectTarget("peer", relay_url="a,b,c", relay_token=raw)
                self.assertEqual(target.effective_relay_token_spec(), expected)

    def test_backup_token_lists_do_not_inherit_missing_credentials(self) -> None:
        for primary, backups, expected in (
            ("shared", (), "shared"),
            ("main", ("first",), "main,first,"),
            ("main", ("", "second"), "main,,second"),
            ("main,", (), "main,,"),
        ):
            with self.subTest(primary=primary, backups=backups):
                target = AetherConnectTarget(
                    "peer", relay_url="a", relay_token=primary,
                    backup_relay_urls=("b", "c"), backup_relay_tokens=backups,
                )
                self.assertEqual(target.effective_relay_token_spec(), expected)

    def test_orphaned_primary_credential_is_not_shared_with_backups(self) -> None:
        for raw in ("", "  ", ",;"):
            with self.subTest(raw=raw):
                target = AetherConnectTarget(
                    "peer", relay_url=raw, relay_token="orphan", backup_relay_urls=("b", "c")
                )
                self.assertEqual(target.effective_relay_url_spec(), "b,c")
                self.assertEqual(target.effective_relay_token_spec(), "")

    def test_ffi_calls_preserve_leading_and_trailing_empty_token_slots(self) -> None:
        client = Mock()
        urls, tokens = "a,b,c", "\r\nsecond\r\n"
        AetherMultiWindowClient.probe_host(client, "peer", "", urls, tokens)
        client.core.probe_host.assert_called_once_with("peer", "", urls, tokens)
        with AetherMultiWindowClient.connect_tunnel(client, "peer", "", urls, tokens):
            client.core.connect_tunnel.assert_called_once_with("peer", "", urls, tokens)
        with AetherStreamSlot("slot", client.core, _FakeFfi()) as slot:
            slot.connect(AetherConnectTarget("peer", relay_url=urls, relay_token=tokens))
            self.assertEqual(client.core.connect_viewer.call_args.args[2:4], (urls, ",second,"))

    def test_backup_slots_are_single_values(self) -> None:
        with self.assertRaises(ValueError):
            AetherConnectTarget(host_id="peer-1", backup_relay_urls=("b,c",))
        with self.assertRaises(ValueError):
            AetherConnectTarget(host_id="peer-1", backup_relay_tokens=("b;c",))
        with self.assertRaises(ValueError):
            AetherConnectTarget(host_id="peer-1", backup_relay_tokens=("\r\nb",))

    def test_connect_target_validation(self) -> None:
        with self.assertRaises(ValueError):
            AetherConnectTarget(host_id="   ")
        with self.assertRaises(ValueError):
            AetherConnectTarget(host_id="peer-1", target_fps=0)

    def test_ascii_hid_mapper(self) -> None:
        self.assertEqual(AsciiKeyToHidMapper.from_ascii_char("a"), (0x04, False))
        self.assertEqual(AsciiKeyToHidMapper.from_ascii_char("A"), (0x04, True))
        self.assertEqual(AsciiKeyToHidMapper.from_ascii_char("@"), (0x1F, True))
        self.assertIsNone(AsciiKeyToHidMapper.from_ascii_char("中"))

    def test_stream_state_helpers(self) -> None:
        st = AetherStreamState(slot_id="win-1", display_width=2560, display_height=1440)
        self.assertFalse(st.is_connected)
        self.assertAlmostEqual(st.aspect_ratio, 2560 / 1440, places=4)
        st.connection_state = AetherConnectionState.CONNECTED
        self.assertTrue(st.is_connected)


class _FakeDisplay:
    def __init__(self, display_id: int, width: int, height: int, is_primary: bool = False) -> None:
        self.display_id = display_id
        self.width = width
        self.height = height
        self.is_primary = is_primary


class _FakeConnectInfo:
    def __init__(self, host_name: str, displays: list[_FakeDisplay]) -> None:
        self.host_name = host_name
        self.host_os = "windows"
        self.codec = "h264"
        self.display_width = displays[0].width
        self.display_height = displays[0].height
        self.displays = displays


class _FakeFfi:
    class MobileViewerCallback:
        pass


class _FakeSession:
    def __init__(self) -> None:
        self.disconnected = False
        self.keys: list[tuple[int, bool]] = []
        self.clipboard: list[str] = []
        self.selected_displays: list[int] = []
        self.keyframes: list[int] = []
        self.privacy: list[bool] = []

    def disconnect(self) -> None:
        self.disconnected = True

    def send_key(self, hid_usage: int, pressed: bool) -> None:
        self.keys.append((hid_usage, pressed))

    def send_clipboard_text(self, text: str) -> None:
        self.clipboard.append(text)

    def select_display(self, display_id: int) -> None:
        self.selected_displays.append(display_id)

    def request_keyframe(self, display_id: int) -> None:
        self.keyframes.append(display_id)

    def set_privacy_screen(self, enabled: bool) -> None:
        self.privacy.append(enabled)


class _FakeCore:
    def __init__(self, hook: object = None) -> None:
        self.callbacks: list[object] = []
        self.sessions: list[_FakeSession] = []
        self.hook = hook

    def connect_viewer(self, *_args: object) -> _FakeSession:
        cb = _args[-1]
        sess = _FakeSession()
        self.callbacks.append(cb)
        self.sessions.append(sess)
        if callable(self.hook):
            self.hook(cb, sess)
        return sess


class SlotLifecycleAndReconnectTests(unittest.TestCase):
    def test_reentrant_connect_from_state_handler_supersedes_outer_attempt(self) -> None:
        core = _FakeCore()
        slot = AetherStreamSlot("reentrant", core, _FakeFfi())

        def reconnect(state: AetherStreamState) -> None:
            if state.host_id == "first" and state.connection_state == AetherConnectionState.CONNECTING:
                slot.connect(AetherConnectTarget(host_id="second"))

        slot.set_state_handler(reconnect)
        worker = threading.Thread(
            target=slot.connect, args=(AetherConnectTarget(host_id="first"),), daemon=True
        )
        worker.start()
        worker.join(timeout=2)
        self.assertFalse(worker.is_alive(), "reentrant callback deadlocked")
        self.assertEqual(slot.state.host_id, "second")
        self.assertEqual(len(core.sessions), 1)
        self.assertFalse(core.sessions[0].disconnected)

    def test_stale_callbacks_ignored_in_both_orders_after_reconnect(self) -> None:
        # Order 1: B, B, A -> counts must reach 1, 2 and stay 2 after stale A callback.
        core = _FakeCore()
        slot = AetherStreamSlot("slot-1", core, _FakeFfi())
        counts: list[int] = []
        count = 0

        def on_frame(_frame: object) -> None:
            nonlocal count
            count += 1
            counts.append(count)

        slot.set_frame_handler(on_frame)
        slot.connect(AetherConnectTarget(host_id="host-A"))
        cb_a = core.callbacks[0]
        slot.connect(AetherConnectTarget(host_id="host-B"))
        cb_b = core.callbacks[1]

        cb_b.on_video_frame("frame-b1")  # type: ignore[attr-defined]
        self.assertEqual(counts, [1])
        cb_b.on_video_frame("frame-b2")  # type: ignore[attr-defined]
        self.assertEqual(counts, [1, 2])
        cb_a.on_video_frame("stale-a")  # type: ignore[attr-defined]
        cb_a.on_disconnected("stale-a-closed")  # type: ignore[attr-defined]
        self.assertEqual(counts, [1, 2])
        self.assertEqual(slot.state.host_id, "host-B")

        # Order 2: A, B, B -> counts must be 0 (not incremented), then 1, then 2.
        count = 0
        counts.clear()
        slot.connect(AetherConnectTarget(host_id="host-A2"))
        cb_a2 = core.callbacks[2]
        slot.connect(AetherConnectTarget(host_id="host-B2"))
        cb_b2 = core.callbacks[3]

        cb_a2.on_video_frame("stale-a2")  # type: ignore[attr-defined]
        self.assertEqual(count, 0)
        cb_b2.on_video_frame("frame-b2-1")  # type: ignore[attr-defined]
        self.assertEqual(count, 1)
        cb_b2.on_video_frame("frame-b2-2")  # type: ignore[attr-defined]
        self.assertEqual(count, 2)
        self.assertEqual(counts, [1, 2])

    def test_startup_sync_callbacks_and_disconnect_stops_input(self) -> None:
        # 1. Synchronous on_connected before connect_viewer returns must replay select_display/privacy/keyframe.
        disps = [_FakeDisplay(0, 1920, 1080, True), _FakeDisplay(1, 2560, 1440, False)]
        core_sync = _FakeCore(
            hook=lambda cb, _s: cb.on_connected(_FakeConnectInfo("HostSync", disps))
        )
        slot = AetherStreamSlot("slot-sync", core_sync, _FakeFfi())
        slot.connect(
            AetherConnectTarget(
                host_id="host-sync", initial_display_id=1, privacy_screen_override=True
            )
        )
        sess = core_sync.sessions[0]
        self.assertEqual(sess.selected_displays, [1])
        self.assertEqual(sess.privacy, [True])
        self.assertEqual(sess.keyframes, [1])
        self.assertEqual(slot.state.display_width, 2560)

        # CRLF must emit a single Return keystroke (0x28), not two.
        self.assertTrue(slot.send_text("a\r\nb"))
        returns = [k for k in sess.keys if k == (0x28, True)]
        self.assertEqual(len(returns), 1)

        # Disconnect stops all further input immediately.
        slot.disconnect()
        before = len(sess.keys)
        slot.send_hid_key(0x04, True)
        self.assertFalse(slot.send_text("x"))
        self.assertEqual(len(sess.keys), before)
        self.assertTrue(sess.disconnected)

        # 2. Synchronous on_disconnected before connect_viewer returns must immediately disconnect session.
        core_dead = _FakeCore(hook=lambda cb, _s: cb.on_disconnected("rejected"))
        slot_dead = AetherStreamSlot("slot-dead", core_dead, _FakeFfi())
        slot_dead.connect(AetherConnectTarget(host_id="host-dead"))
        self.assertTrue(core_dead.sessions[0].disconnected)
        self.assertEqual(slot_dead.state.connection_state, AetherConnectionState.DISCONNECTED)
        self.assertFalse(slot_dead.send_text("blocked"))

        # 3. view_only blocks keyboard, pointer, mouse, and clipboard input.
        core_vo = _FakeCore()
        slot_vo = AetherStreamSlot("slot-vo", core_vo, _FakeFfi())
        slot_vo.connect(AetherConnectTarget(host_id="host-vo", view_only=True))
        self.assertFalse(slot_vo.send_text("中文"))
        slot_vo.send_hid_key(0x04, True)
        slot_vo.send_pointer_move(0.25, 0.75)
        self.assertEqual(core_vo.sessions[0].clipboard, [])
        self.assertEqual(core_vo.sessions[0].keys, [])
        self.assertEqual((slot_vo.state.cursor_norm_x, slot_vo.state.cursor_norm_y), (0.5, 0.5))


class LiveFfiSmokeTests(unittest.TestCase):
    def test_python_uniffi_core_identity_and_invite_parsing(self) -> None:
        ffi_dir = SDK_SRC / "aether_client" / "_ffi"
        if not (ffi_dir / "aether_mobile_ffi.py").is_file():
            self.skipTest("UniFFI Python bindings not generated yet (run scripts/windows-build-sdk.ps1)")

        with tempfile.TemporaryDirectory(prefix="aether-py-sdk-") as tmp:
            client1 = AetherMultiWindowClient(tmp, device_name="PyTest-1")
            self.assertEqual(len(client1.local_endpoint_id), 64)
            self.assertGreaterEqual(client1.protocol_version(), 1)
            self.assertTrue(len(client1.sdk_version()) > 0)

            # Identity persists across restarts in same data_dir.
            client2 = AetherMultiWindowClient(tmp, device_name="PyTest-1")
            self.assertEqual(client1.local_endpoint_id, client2.local_endpoint_id)

            invite = client1.parse_invite_uri(
                f"aether://connect?id={client1.local_endpoint_id}&name=LabMac&relay=https%3A%2F%2Frelay.example.com"
            )
            self.assertIsNotNone(invite)
            self.assertEqual(invite.device_name, "LabMac")
            self.assertEqual(invite.relay_url, "https://relay.example.com")

            slot = client1.get_or_create_slot("window-1")
            nx, ny = slot.map_viewport_point(960, 540, 1920, 1080)
            self.assertAlmostEqual(nx, 0.5, places=2)
            self.assertAlmostEqual(ny, 0.5, places=2)
            client1.close_all()

    def test_c_abi_shared_library_via_ctypes(self) -> None:
        c_lib_env = os.environ.get("AETHER_C_ABI_LIB")
        if not c_lib_env or not Path(c_lib_env).is_file():
            self.skipTest("AETHER_C_ABI_LIB not set (run scripts/windows-build-sdk.ps1)")

        lib = ctypes.CDLL(c_lib_env)
        lib.aether_protocol_version.restype = ctypes.c_uint16
        lib.aether_sdk_version.restype = ctypes.c_void_p
        lib.aether_string_free.argtypes = [ctypes.c_void_p]
        lib.aether_core_create.argtypes = [
            ctypes.c_char_p,
            ctypes.c_char_p,
            ctypes.POINTER(ctypes.c_void_p),
        ]
        lib.aether_core_create.restype = ctypes.c_void_p
        lib.aether_core_local_endpoint_id.argtypes = [ctypes.c_void_p]
        lib.aether_core_local_endpoint_id.restype = ctypes.c_void_p
        lib.aether_core_destroy.argtypes = [ctypes.c_void_p]
        lib.aether_parse_pair_uri_json.argtypes = [ctypes.c_char_p]
        lib.aether_parse_pair_uri_json.restype = ctypes.c_void_p

        self.assertGreaterEqual(lib.aether_protocol_version(), 1)
        ver_ptr = lib.aether_sdk_version()
        self.assertTrue(ver_ptr)
        ver = ctypes.cast(ver_ptr, ctypes.c_char_p).value.decode("utf-8")
        lib.aether_string_free(ver_ptr)
        self.assertTrue(len(ver) > 0)

        with tempfile.TemporaryDirectory(prefix="aether-c-abi-py-") as tmp:
            err_ptr = ctypes.c_void_p(0)
            core = lib.aether_core_create(tmp.encode("utf-8"), b"CTypesHost", ctypes.byref(err_ptr))
            self.assertEqual(err_ptr.value or 0, 0)
            self.assertTrue(core)

            id_ptr = lib.aether_core_local_endpoint_id(core)
            endpoint_id = ctypes.cast(id_ptr, ctypes.c_char_p).value.decode("utf-8")
            lib.aether_string_free(id_ptr)
            self.assertEqual(len(endpoint_id), 64)

            uri = f"aether://connect?id={endpoint_id}&name=WinStudio&relay=https%3A%2F%2Frelay.example.com"
            parsed_ptr = lib.aether_parse_pair_uri_json(uri.encode("utf-8"))
            parsed = json.loads(ctypes.cast(parsed_ptr, ctypes.c_char_p).value.decode("utf-8"))
            lib.aether_string_free(parsed_ptr)
            self.assertEqual(parsed["device_name"], "WinStudio")
            self.assertEqual(parsed["endpoint_id"], endpoint_id)

            lib.aether_core_destroy(core)


if __name__ == "__main__":
    unittest.main()
