from __future__ import annotations

from dataclasses import replace
from pathlib import Path
import threading
from typing import Any, Callable

from .models import (
    AetherConnectTarget,
    AetherConnectionState,
    AetherMouseButton,
    AetherStreamState,
    AsciiKeyToHidMapper,
)


def _load_ffi() -> Any:
    from ._ffi import aether_mobile_ffi as ffi  # type: ignore[import-not-found]

    return ffi


class AetherStreamSlot:
    """Single window/slot remote-desktop viewer stream backed by `aether_mobile_ffi`."""

    def __init__(self, slot_id: str, core: Any, ffi: Any) -> None:
        self.slot_id = slot_id
        self._core = core
        self._ffi = ffi
        self._lock = threading.Lock()
        self._session: Any = None
        self._gen = 0
        self._state = AetherStreamState(slot_id=slot_id)
        self._on_frame: Callable[[Any], None] | None = None
        self._on_state: Callable[[AetherStreamState], None] | None = None
        self._on_clipboard: Callable[[str], None] | None = None

    @property
    def state(self) -> AetherStreamState:
        with self._lock:
            return replace(self._state)

    def set_frame_handler(self, handler: Callable[[Any], None] | None) -> None:
        with self._lock:
            self._on_frame = handler

    def set_state_handler(self, handler: Callable[[AetherStreamState], None] | None) -> None:
        with self._lock:
            self._on_state = handler
            snap = replace(self._state)
        if handler is not None:
            handler(snap)

    def set_clipboard_handler(self, handler: Callable[[str], None] | None) -> None:
        with self._lock:
            self._on_clipboard = handler

    def connect(self, target: AetherConnectTarget) -> None:
        self.disconnect()
        with self._lock:
            self._gen += 1
            gen = self._gen
            self._state = AetherStreamState(
                slot_id=self.slot_id,
                host_id=target.host_id.strip(),
                connection_state=AetherConnectionState.CONNECTING,
                quality_preset=target.quality_preset,
                target_fps=target.target_fps,
                view_only=target.view_only,
            )
            cb_state = self._on_state
            snap = replace(self._state)
        if cb_state is not None:
            cb_state(snap)

        slot = self

        class _Callback(self._ffi.MobileViewerCallback):
            def on_connected(self, info: Any) -> None:
                with slot._lock:
                    if slot._gen != gen:
                        return
                    displays = list(info.displays)
                    initial_id = target.initial_display_id
                    if initial_id is None or not any(d.display_id == initial_id for d in displays):
                        primary = next((d for d in displays if d.is_primary), None)
                        initial_id = (
                            primary.display_id
                            if primary is not None
                            else (displays[0].display_id if displays else 0)
                        )
                    slot._state.connection_state = AetherConnectionState.CONNECTED
                    slot._state.host_name = info.host_name
                    slot._state.host_os = info.host_os
                    slot._state.codec = info.codec
                    slot._state.display_width = max(int(info.display_width), 320)
                    slot._state.display_height = max(int(info.display_height), 240)
                    slot._state.active_display_id = initial_id
                    slot._state.displays = displays
                    slot._state.last_error = None
                    sess = slot._session
                    cb = slot._on_state
                    cur = replace(slot._state)
                if sess is not None:
                    if target.privacy_screen_override is not None:
                        sess.set_privacy_screen(target.privacy_screen_override)
                    sess.request_keyframe(initial_id)
                if cb is not None:
                    cb(cur)

            def on_video_frame(self, frame: Any) -> None:
                with slot._lock:
                    if slot._gen != gen:
                        return
                    fn = slot._on_frame
                if fn is not None:
                    fn(frame)

            def on_displays_updated(self, displays: list[Any]) -> None:
                with slot._lock:
                    if slot._gen != gen:
                        return
                    slot._state.displays = list(displays)
                    cb = slot._on_state
                    cur = replace(slot._state)
                if cb is not None:
                    cb(cur)

            def on_telemetry(self, telemetry: Any) -> None:
                with slot._lock:
                    if slot._gen != gen:
                        return
                    slot._state.telemetry = telemetry

            def on_clipboard_text(self, text: str) -> None:
                with slot._lock:
                    if slot._gen != gen:
                        return
                    fn = slot._on_clipboard
                if fn is not None:
                    fn(text)

            def on_privacy_state(self, active: bool) -> None:
                with slot._lock:
                    if slot._gen != gen:
                        return
                    slot._state.privacy_active = active

            def on_host_notice(self, level: int, message: str) -> None:
                with slot._lock:
                    if slot._gen != gen:
                        return
                    slot._state.host_notice = message or None

            def on_disconnected(self, reason: str) -> None:
                with slot._lock:
                    if slot._gen != gen:
                        return
                    slot._session = None
                    slot._state.connection_state = AetherConnectionState.DISCONNECTED
                    slot._state.last_error = reason or None
                    cb = slot._on_state
                    cur = replace(slot._state)
                if cb is not None:
                    cb(cur)

        opened = self._core.connect_viewer(
            target.host_id.strip(),
            target.direct_addr.strip(),
            target.effective_relay_url_spec(),
            target.effective_relay_token_spec(),
            target.quality_preset,
            target.target_fps,
            target.view_only,
            _Callback(),
        )
        with self._lock:
            if self._gen != gen:
                opened.disconnect()
                return
            self._session = opened

    def disconnect(self) -> None:
        with self._lock:
            self._gen += 1
            old = self._session
            self._session = None
            self._state.connection_state = AetherConnectionState.DISCONNECTED
            self._state.telemetry = None
        if old is not None:
            old.disconnect()

    def map_viewport_point(
        self, x: float, y: float, viewport_w: float, viewport_h: float
    ) -> tuple[float, float]:
        st = self.state
        pt = self._ffi.map_touch_to_remote_point(
            float(x),
            float(y),
            max(float(viewport_w), 1.0),
            max(float(viewport_h), 1.0),
            float(max(st.display_width, 1)),
            float(max(st.display_height, 1)),
        )
        return (min(max(pt.x, 0.0), 1.0), min(max(pt.y, 0.0), 1.0))

    def send_pointer_move(self, norm_x: float, norm_y: float, dx: int = 0, dy: int = 0) -> None:
        with self._lock:
            sess = self._session
            disp = self._state.active_display_id
            x = min(max(float(norm_x), 0.0), 1.0)
            y = min(max(float(norm_y), 0.0), 1.0)
            self._state.cursor_norm_x = x
            self._state.cursor_norm_y = y
        if sess is not None:
            sess.send_pointer_move(disp, x, y, max(-32768, min(32767, dx)), max(-32768, min(32767, dy)))

    def send_mouse_click(
        self, norm_x: float, norm_y: float, button: AetherMouseButton = AetherMouseButton.LEFT
    ) -> None:
        with self._lock:
            sess = self._session
            disp = self._state.active_display_id
        if sess is not None:
            x = min(max(float(norm_x), 0.0), 1.0)
            y = min(max(float(norm_y), 0.0), 1.0)
            sess.send_mouse_button(disp, x, y, button.value, True)
            sess.send_mouse_button(disp, x, y, button.value, False)

    def send_hid_key(self, hid_usage: int, pressed: bool) -> None:
        with self._lock:
            sess = self._session
        if sess is not None:
            sess.send_key(int(hid_usage), bool(pressed))

    def send_text(self, text: str) -> bool:
        with self._lock:
            sess = self._session
        if sess is None:
            return False
        if not text:
            return True
        mapped = [AsciiKeyToHidMapper.from_ascii_char(c) for c in text]
        if any(m is None for m in mapped):
            sess.send_clipboard_text(text)
            return False
        for pair in mapped:
            assert pair is not None
            hid, shift = pair
            if shift:
                sess.send_key(AsciiKeyToHidMapper.HID_LEFT_SHIFT, True)
            sess.send_key(hid, True)
            sess.send_key(hid, False)
            if shift:
                sess.send_key(AsciiKeyToHidMapper.HID_LEFT_SHIFT, False)
        return True

    def request_keyframe(self) -> None:
        with self._lock:
            sess = self._session
            disp = self._state.active_display_id
        if sess is not None:
            sess.request_keyframe(disp)


class AetherTunnelClient:
    """Ergonomic Python wrapper over a multiplexed headless `MobileTunnelSession`."""

    def __init__(self, session: Any) -> None:
        self._session = session

    def info(self) -> Any:
        return self._session.info()

    def run_exec(self, command: str, cwd: str | None = None) -> str:
        return str(self._session.run_exec(command, cwd))

    def fs_list(self, path: str = "") -> Any:
        return self._session.fs_list(path)

    def disconnect(self) -> None:
        self._session.disconnect()


class AetherMultiWindowClient:
    """Multi-window desktop/agent client facade for Windows, Linux, and macOS."""

    def __init__(self, data_dir: str | Path, device_name: str = "AetherDesk Python SDK") -> None:
        self._ffi = _load_ffi()
        path = Path(data_dir)
        path.mkdir(parents=True, exist_ok=True)
        self.core = self._ffi.AetherMobileCore(str(path), device_name)
        self.local_endpoint_id: str = self.core.local_endpoint_id()
        self.short_local_id: str = self.core.short_local_id()
        self._lock = threading.Lock()
        self._slots: dict[str, AetherStreamSlot] = {}

    def sdk_version(self) -> str:
        return str(self._ffi.sdk_version())

    def protocol_version(self) -> int:
        return int(self._ffi.protocol_version())

    def parse_invite_uri(self, uri: str) -> Any:
        return self._ffi.parse_pair_uri(uri.strip())

    def probe_host(
        self,
        host_id: str,
        direct_addr: str = "",
        relay_url: str = "",
        relay_token: str = "",
    ) -> Any:
        return self.core.probe_host(
            host_id.strip(),
            direct_addr.strip(),
            relay_url.strip(),
            relay_token.strip(),
        )

    def connect_tunnel(
        self,
        host_id: str,
        direct_addr: str = "",
        relay_url: str = "",
        relay_token: str = "",
    ) -> AetherTunnelClient:
        sess = self.core.connect_tunnel(
            host_id.strip(),
            direct_addr.strip(),
            relay_url.strip(),
            relay_token.strip(),
        )
        return AetherTunnelClient(sess)

    def get_or_create_slot(self, slot_id: str) -> AetherStreamSlot:
        key = slot_id.strip()
        if not key:
            raise ValueError("slot_id must not be blank")
        with self._lock:
            if key not in self._slots:
                self._slots[key] = AetherStreamSlot(key, self.core, self._ffi)
            return self._slots[key]

    def close_slot(self, slot_id: str) -> None:
        with self._lock:
            removed = self._slots.pop(slot_id.strip(), None)
        if removed is not None:
            removed.disconnect()

    def close_all(self) -> None:
        with self._lock:
            all_slots = list(self._slots.values())
            self._slots.clear()
        for slot in all_slots:
            slot.disconnect()
