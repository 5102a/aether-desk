from __future__ import annotations

import ctypes
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

SDK_SRC = Path(__file__).resolve().parents[1] / "src"
if str(SDK_SRC) not in sys.path:
    sys.path.insert(0, str(SDK_SRC))

from aether_client import (  # noqa: E402
    AetherConnectTarget,
    AetherConnectionState,
    AetherMultiWindowClient,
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
        self.assertEqual(distinct.effective_relay_token_spec(), "tok-primary,tok-backup1,tok-primary")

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
