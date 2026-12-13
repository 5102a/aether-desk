from __future__ import annotations

from dataclasses import dataclass, field
from enum import Enum
import re
from typing import Any


class AetherConnectionState(str, Enum):
    IDLE = "idle"
    CONNECTING = "connecting"
    CONNECTED = "connected"
    DISCONNECTED = "disconnected"
    ERROR = "error"


class AetherMouseButton(str, Enum):
    LEFT = "left"
    RIGHT = "right"
    MIDDLE = "middle"


@dataclass(frozen=True)
class AetherConnectTarget:
    host_id: str
    direct_addr: str = ""
    relay_url: str = ""
    relay_token: str = ""
    backup_relay_urls: tuple[str, ...] = ()
    backup_relay_tokens: tuple[str, ...] = ()
    quality_preset: str = "smooth"
    target_fps: int = 60
    view_only: bool = False
    initial_display_id: int | None = None
    privacy_screen_override: bool | None = None

    def __post_init__(self) -> None:
        if not self.host_id or not self.host_id.strip():
            raise ValueError("host_id must not be blank")
        if not (1 <= self.target_fps <= 240):
            raise ValueError(f"target_fps ({self.target_fps}) must be within 1..240")

    def _resolved_relay_pairs(self) -> list[tuple[str, str]]:
        raw_primary_urls = [u.strip() for u in re.split(r"[,;\r\n]+", self.relay_url) if u.strip()]
        raw_primary_tokens = [t.strip() for t in re.split(r"[,;\r\n]+", self.relay_token)]
        primary_tok_default = raw_primary_tokens[0] if raw_primary_tokens else ""

        candidates: list[tuple[str, str]] = []
        for idx, url in enumerate(raw_primary_urls):
            tok = raw_primary_tokens[idx] if idx < len(raw_primary_tokens) and raw_primary_tokens[idx] else primary_tok_default
            candidates.append((url, tok))
        for idx, raw_url in enumerate(self.backup_relay_urls):
            url = raw_url.strip()
            if not url:
                continue
            cand_tok = self.backup_relay_tokens[idx].strip() if idx < len(self.backup_relay_tokens) else ""
            candidates.append((url, cand_tok or primary_tok_default))

        seen: set[str] = set()
        ordered: list[tuple[str, str]] = []
        for url, tok in candidates:
            key = url.lower()
            if key not in seen:
                seen.add(key)
                ordered.append((url, tok))
        return ordered

    def effective_relay_url_spec(self) -> str:
        return ",".join(url for url, _ in self._resolved_relay_pairs())

    def effective_relay_token_spec(self) -> str:
        pairs = self._resolved_relay_pairs()
        if not pairs:
            return self.relay_token.strip()
        tokens = [tok for _, tok in pairs]
        if len(set(tokens)) <= 1:
            return tokens[0]
        return ",".join(tokens)


@dataclass
class AetherStreamState:
    slot_id: str
    host_id: str = ""
    connection_state: AetherConnectionState = AetherConnectionState.IDLE
    host_name: str = ""
    host_os: str = ""
    codec: str = "h264"
    display_width: int = 1920
    display_height: int = 1080
    active_display_id: int = 0
    displays: list[Any] = field(default_factory=list)
    telemetry: Any = None
    quality_preset: str = "smooth"
    target_fps: int = 60
    view_only: bool = False
    privacy_active: bool = False
    host_notice: str | None = None
    last_error: str | None = None
    cursor_norm_x: float = 0.5
    cursor_norm_y: float = 0.5

    @property
    def is_connected(self) -> bool:
        return self.connection_state == AetherConnectionState.CONNECTED

    @property
    def aspect_ratio(self) -> float:
        return max(self.display_width, 1) / max(self.display_height, 1)


class AsciiKeyToHidMapper:
    """Map printable US-QWERTY ASCII chars (plus \\n, \\t) to (USB HID Page 0x07, shift)."""

    HID_LEFT_CTRL = 0xE0
    HID_LEFT_SHIFT = 0xE1
    HID_LEFT_ALT = 0xE2
    HID_LEFT_META = 0xE3

    _PUNCT: dict[str, tuple[int, bool]] = {
        "\n": (0x28, False),
        "\r": (0x28, False),
        "\t": (0x2B, False),
        " ": (0x2C, False),
        "-": (0x2D, False),
        "_": (0x2D, True),
        "=": (0x2E, False),
        "+": (0x2E, True),
        "[": (0x2F, False),
        "{": (0x2F, True),
        "]": (0x30, False),
        "}": (0x30, True),
        "\\": (0x31, False),
        "|": (0x31, True),
        ";": (0x33, False),
        ":": (0x33, True),
        "'": (0x34, False),
        '"': (0x34, True),
        "`": (0x35, False),
        "~": (0x35, True),
        ",": (0x36, False),
        "<": (0x36, True),
        ".": (0x37, False),
        ">": (0x37, True),
        "/": (0x38, False),
        "?": (0x38, True),
        "!": (0x1E, True),
        "@": (0x1F, True),
        "#": (0x20, True),
        "$": (0x21, True),
        "%": (0x22, True),
        "^": (0x23, True),
        "&": (0x24, True),
        "*": (0x25, True),
        "(": (0x26, True),
        ")": (0x27, True),
    }

    @classmethod
    def from_ascii_char(cls, ch: str) -> tuple[int, bool] | None:
        if len(ch) != 1:
            return None
        code = ord(ch)
        if 0x61 <= code <= 0x7A:
            return (0x04 + (code - 0x61), False)
        if 0x41 <= code <= 0x5A:
            return (0x04 + (code - 0x41), True)
        if 0x31 <= code <= 0x39:
            return (0x1E + (code - 0x31), False)
        if code == 0x30:
            return (0x27, False)
        return cls._PUNCT.get(ch)
